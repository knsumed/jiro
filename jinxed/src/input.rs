//! Keyboards, mice, tablets and gamepads on USB, whichever controller they
//! are on: what each is (`jinxed::usb::hid`), and where what they say goes:
//! keys and pointer moves to the queues of `irq`, as if PS/2, and gamepads
//! to the Linux programs that read `/dev/input`.

use core::ptr::addr_of_mut;

use jinxed::keyboard;
use jinxed::linux::notify::Did;
use jinxed::mouse::gestures::{self, Taste};
use jinxed::usb::hid::{self, Input, Interface, Kind, Out};
use jinxed::usb::pad::{Id, Pad};
use jinxed::usb::setup;

use crate::arch::{irq, ps2mouse};
use crate::sched;
use crate::usbbus::clear;

/// Interfaces jinxed listens to at once, on all controllers.
pub const MAX: usize = 16;
pub const MAX_PADS: usize = 4;

struct Slot {
    used: bool,
    input: Input,
    /// Its gamepad's place in `PADS`.
    pad: Option<u8>,
    /// The lights it was told to show.
    lights: u8,
}

struct State {
    slots: [Slot; MAX],
    pads: [Pad; MAX_PADS],
    /// The PS/2 keyboard's lights, once it was told: they are as the
    /// firmware left them until then. How often it did not take them.
    ps2_lights: Option<u8>,
    ps2_fails: u8,
}

// All zeros, so that it costs nothing in the image.
static mut STATE: State = State {
    slots: [const { Slot { used: false, input: Input::new(), pad: None, lights: 0 } }; MAX],
    pads: [const { Pad::EMPTY }; MAX_PADS],
    ps2_lights: None,
    ps2_fails: 0,
};

fn state() -> &'static mut State {
    // SAFETY: one CPU, and kernel code is never preempted; nothing here
    // calls back.
    unsafe { &mut *addr_of_mut!(STATE) }
}

/// What a new input is, for the log.
#[derive(Clone, Copy, Default)]
pub struct What {
    pub keys: bool,
    pub pointer: bool,
    pub pad: bool,
    /// A pointer that says where each finger is.
    pub touchpad: bool,
}

impl What {
    /// A device with more than one interface is all that they are.
    pub fn or(self, o: What) -> What {
        What { keys: self.keys || o.keys, pointer: self.pointer || o.pointer, pad: self.pad || o.pad, touchpad: self.touchpad || o.touchpad }
    }
}

/// Where a report goes. Interrupts are off.
fn queue(o: Out) {
    match o {
        Out::Key(b) => irq::push_scancode(b),
        Out::Pointer(p) => irq::push_packet(p),
    }
}

/// A new interface of kind `kind`, with its report descriptor `desc` (empty
/// if it gave none): its number here, and what it is. None if jinxed has no
/// use or no room for it.
fn attach(kind: Kind, desc: &[u8], id: Id) -> Option<(u8, What)> {
    let s = state();
    let n = s.slots.iter().position(|s| !s.used)?;
    let k = s.pads.iter().position(|p| !p.used);
    let slot = &mut s.slots[n];
    if !slot.input.start(kind, desc, k.map(|k| &mut s.pads[k]), id) {
        return None;
    }
    slot.used = true;
    slot.pad = k.filter(|&k| s.pads[k].used).map(|k| k as u8);
    slot.lights = 0;
    let what = What { keys: slot.input.keys, pointer: slot.input.pointer, pad: slot.pad.is_some(), touchpad: slot.input.touchpad };
    if what.pointer {
        crate::ui::mouse_plugged();
    }
    Some((n as u8, what))
}

/// A device over Bluetooth with report descriptor `desc`, that calls itself
/// `name`: as `attach`. What it types is not taken without `keys`.
pub fn wireless(desc: &[u8], keys: bool, name: &str) -> Option<(u8, What)> {
    let (n, mut what) = attach(Kind::Other, desc, Id::default())?;
    let s = state();
    if !keys {
        (s.slots[n as usize].input.keys, what.keys) = (false, false);
        if !what.pointer && !what.pad {
            detach(n, sched::now_ms());
            return None;
        }
    }
    if let Some(p) = s.slots[n as usize].pad {
        if !name.is_empty() {
            s.pads[p as usize].rename(name.as_bytes());
        }
        crate::lx::pad::plugged(p, Did::Made { folder: false });
    }
    Some((n, what))
}

/// A device on I2C with report descriptor `desc`: as `attach`.
pub fn wired(desc: &[u8], id: Id) -> Option<(u8, What)> {
    let got = attach(Kind::Other, desc, id)?;
    if let Some(p) = state().slots[got.0 as usize].pad {
        crate::lx::pad::plugged(p, Did::Made { folder: false });
    }
    Some(got)
}

/// A control transfer to the device being set up: the setup packet, and
/// where its data is. False if it failed.
pub type Ask<'a> = &'a mut dyn FnMut(u64, Option<(u64, u16)>) -> bool;

/// Who made a device, and the number of the text that names it.
#[derive(Clone, Copy)]
pub struct Who {
    id: Id,
    text: u8,
}

/// Who made the device that answers `ask`; `buf` is a page for its answers.
pub fn who(buf: u64, ask: Ask) -> Who {
    clear(buf, 18);
    ask(setup(0x80, 6, 0x0100, 0, 18), Some((buf, 18)));
    // SAFETY: the caller's page.
    let d = unsafe { core::slice::from_raw_parts(buf as *const u8, 18) };
    let word = |at: usize| u16::from_le_bytes([d[at], d[at + 1]]);
    Who { id: Id { vendor: word(8), product: word(10), version: word(12) }, text: d[15] }
}

/// Interface `i` of a device just configured: asks for its report
/// descriptor, into the page at `buf`, and attaches it.
pub fn describe(i: &Interface, who: Who, buf: u64, ask: Ask) -> Option<(u8, What)> {
    const LONGEST: u16 = 4096;
    let n = i.number as u16;
    let hid = i.kind != Kind::Xbox;
    let mut len = 0;
    if hid {
        // Reports only when something changes; not all know that request.
        ask(setup(0x21, 0x0A, 0, n, 0), None);
        let wanted = i.desc_len.min(LONGEST);
        clear(buf, wanted as usize);
        if wanted > 0 && ask(setup(0x81, 6, 0x2200, n, wanted), Some((buf, wanted))) {
            len = wanted as usize;
        }
    }
    if i.boot {
        // The reports its descriptor tells of, or the boot protocol's.
        ask(setup(0x21, 0x0B, (len > 0) as u16, n, 0), None);
    }
    let id = if hid { Id { version: i.version, ..who.id } } else { who.id };
    // SAFETY: the caller's page.
    let mut desc = unsafe { core::slice::from_raw_parts(buf as *const u8, len) };
    if (id.vendor, id.product) == hid::PEN_PARTNER {
        unsafe { (buf as *mut [u8; 2]).write([2, 2]) };
        if ask(setup(0x21, 9, 0x0302, n, 2), Some((buf, 2))) {
            desc = hid::PEN_PARTNER_REPORT;
        }
    }
    let got = attach(i.kind, desc, id);
    // A touchpad is a mouse until it is asked for its fingers; if it does
    // not take that, it stays one.
    for k in 0..MODES {
        let Some((id, b, len)) = got.and_then(|(n, _)| modes(n, k)) else { break };
        unsafe { (buf as *mut [u8; 8]).write(b) };
        ask(setup(0x21, 9, 0x0300 | id as u16, n, len as u16), Some((buf, len as u16)));
    }
    if let Some((n, What { pad: true, .. })) = got {
        // What it calls itself, in English.
        const TEXT: u16 = 126;
        clear(buf, TEXT as usize);
        if who.text != 0 {
            ask(setup(0x80, 6, 0x0300 | who.text as u16, 0x0409, TEXT), Some((buf, TEXT)));
        }
        let d = unsafe { core::slice::from_raw_parts(buf as *const u8, TEXT as usize) };
        let end = (d[0] as usize).clamp(2, d.len());
        let mut name = [0u8; TEXT as usize / 2];
        let mut k = 0;
        for c in d[2..end].chunks_exact(2) {
            name[k] = if c[1] == 0 { c[0] } else { b'?' };
            k += 1;
        }
        let s = state();
        if let Some(p) = s.slots[n as usize].pad {
            if d[1] == 3 && k > 0 {
                s.pads[p as usize].rename(&name[..k]);
            }
            crate::lx::pad::plugged(p, Did::Made { folder: false });
        }
    }
    got
}

/// Bytes of the longest report of input `n`.
pub fn longest(n: u8) -> usize {
    state().slots[n as usize % MAX].input.longest()
}

/// How many bytes to ask for at once from input `n`, whose endpoint sends
/// packets of `mps`: whole packets, so that none is ever too long, in
/// `room` bytes.
pub fn room(n: u8, mps: u32, room: u32) -> u32 {
    let packets = (state().slots[n as usize % MAX].input.longest() as u32).div_ceil(mps).max(1);
    packets.min(room / mps).max(1) * mps
}

/// Input `n` sent `report`, at `now` ms.
pub fn report(n: u8, report: &[u8], now: u64) {
    let s = state();
    let slot = &mut s.slots[n as usize % MAX];
    let pad = slot.pad.map(|k| &mut s.pads[k as usize]);
    if slot.input.report(report, now, pad, &mut queue) {
        crate::lx::pad::changed();
    }
}

/// Input `n` stalled, or something was plugged in or out: nothing stays
/// held down.
pub fn release(n: u8, now: u64) {
    state().slots[n as usize % MAX].input.release(now, &mut queue);
}

/// Input `n` is gone.
pub fn detach(n: u8, now: u64) {
    release(n, now);
    let s = state();
    let slot = &mut s.slots[n as usize % MAX];
    slot.used = false;
    if let Some(k) = slot.pad.take() {
        s.pads[k as usize].used = false;
        crate::lx::pad::changed();
        crate::lx::pad::plugged(k, Did::Deleted { folder: false });
    }
}

/// The report that puts input `n`'s lights as they should be (its id, the
/// bytes, how many), if they are not.
pub fn lights(n: u8) -> Option<(u8, [u8; 8], usize)> {
    let slot = &mut state().slots[n as usize % MAX];
    let on = keyboard::lights();
    if core::mem::replace(&mut slot.lights, on) == on {
        return None;
    }
    slot.input.lights(on)
}

/// Feature reports a touchpad is told at most.
pub const MODES: usize = 4;

/// The `k`-th feature report input `n` is to be told before it says where
/// its fingers are, as `lights`.
pub fn modes(n: u8, k: usize) -> Option<(u8, [u8; 8], usize)> {
    state().slots[n as usize % MAX].input.modes(k)
}

/// From the timer, every tick: what came on every controller, the keys held
/// down again, and the PS/2 keyboard's lights.
pub fn tick(now: u64) {
    crate::xhci::tick(now);
    crate::hcd::tick(now);
    crate::vinput::tick();
    crate::i2cbus::tick(now);
    let s = state();
    let mut any = false;
    for slot in s.slots.iter_mut().filter(|s| s.used) {
        any |= slot.input.repeat(now, &mut queue);
    }
    let on = keyboard::lights();
    // Many PCs have no PS/2 keyboard: after a few tries, none is asked.
    if s.ps2_lights != Some(on) && s.ps2_fails < 3 {
        s.ps2_lights = Some(on);
        s.ps2_fails = if ps2mouse::lights(on) { 0 } else { s.ps2_fails + 1 };
    }
    if any {
        sched::wake_key();
    }
}

/// After a sleep: the PS/2 keyboard's lights are off.
pub fn woken() {
    let s = state();
    (s.ps2_lights, s.ps2_fails) = (None, 0);
}

pub fn has_touchpad() -> bool {
    state().slots.iter().any(|s| s.used && s.input.touchpad)
}

/// How the owner wants touchpads, at boot once the files are there.
pub fn read_taste() {
    let mut text = [0u8; 128];
    if let Ok(n) = crate::disk::files().read(gestures::FILE, 0, &mut text) {
        Taste::parse(&text[..n]).set();
    }
}

/// From now on, and kept in their file. False if the disk said no.
pub fn set_taste(t: Taste) -> bool {
    t.set();
    crate::disk::files().write(gestures::FILE, &t.write()).is_ok()
}

/// Gamepad `n`, if one is there.
pub fn pad(n: usize) -> Option<&'static Pad> {
    state().pads.get(n).filter(|p| p.used)
}
