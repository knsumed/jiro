//! Bluetooth: `jinxed::bt` is the whole of it but the wires. A USB
//! controller's driver (`xhci::bt`, `hcd`) finds the adapter, brings what it
//! says, and takes what it is told; here is the rest: the paired devices'
//! file, which jsh's task reads and writes (the timer may not wait for a
//! disk), and the inputs, as if they were on USB.
//! Its memory is taken when the first adapter is plugged in, and kept.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::bt::avrcp::Said;
use jinxed::bt::hci::{Command, Joiner};
use jinxed::bt::host::{Heard, Host, Order, Room, View, World, ACL_MAX};
use jinxed::bt::{bonds, Class};
use jinxed::memory::PAGE;
use lang::key;

use crate::arch::{clock, irq};
use crate::{disk, input, process, rng, sched, serial, sound};

/// What an adapter needs, in frames of its own.
struct Memory {
    room: Room,
    text: [u8; bonds::FILE_MAX],
    host: core::mem::MaybeUninit<Host>,
    /// Events and data being put together: no event is longer.
    events: Joiner<257, false>,
    data: Joiner<ACL_MAX, true>,
}

struct State {
    /// The adapter plugged in: who made it.
    adapter: Option<u16>,
    /// `Memory::host` is there.
    on: bool,
    memory: Option<&'static mut Memory>,
    outside: Outside,
    /// The sound went to headphones, when the user was last told.
    played: bool,
}

/// The inputs attached, a bit each, and how many of the reports that set
/// each up it was told.
struct Outside(u32, [u8; input::MAX]);

static mut STATE: State = State { adapter: None, on: false, memory: None, outside: Outside(0, [0; input::MAX]), played: false };

fn state() -> &'static mut State {
    // SAFETY: one CPU, kernel code is never preempted, and nothing called
    // from here calls back.
    unsafe { &mut *addr_of_mut!(STATE) }
}

impl World for Outside {
    fn random(&mut self, out: &mut [u8]) {
        rng::bytes(out);
    }

    fn attach(&mut self, desc: &[u8], class: Class, keys: bool, name: &str) -> Option<u8> {
        let (n, what) = input::wireless(desc, keys, name)?;
        self.0 |= 1 << n;
        self.1[n as usize % input::MAX] = 0;
        self.log(format_args!("bluetooth: {} connected (keys: {}, pointer: {}, gamepad: {})", class.name(), what.keys, what.pointer, what.pad));
        Some(n)
    }

    fn report(&mut self, input: u8, report: &[u8]) {
        input::report(input, report, sched::now_ms());
        sched::wake_key();
    }

    fn detach(&mut self, input: u8) {
        self.0 &= !(1 << input);
        input::detach(input, sched::now_ms());
        sched::wake_key();
        serial::write_str("bluetooth: an input is gone\n");
    }

    fn pressed(&mut self, what: Said) {
        match what {
            // Down and up, as a media keyboard's.
            Said::Key(k) => {
                irq::push_key(&[0xE0, k, 0xE0, k | 0x80]);
                sched::wake_key();
            }
            Said::Volume(v) => sound::their_volume(v),
        }
    }

    fn log(&mut self, line: core::fmt::Arguments) {
        let _ = writeln!(serial::Serial, "{}", line);
    }
}

fn host() -> Option<(&'static mut Host, &'static mut Outside)> {
    let s = state();
    let m = s.memory.as_mut().filter(|_| s.on)?;
    // SAFETY: `on` says that `poll` wrote it.
    Some((unsafe { m.host.assume_init_mut() }, &mut s.outside))
}

/// A driver has an adapter: its maker's and its own USB numbers. False if
/// there is one already.
pub fn plugged([v, w, p, q]: [u8; 4]) -> bool {
    let s = state();
    if s.adapter.is_some() {
        return false;
    }
    let vendor = u16::from_le_bytes([v, w]);
    let _ = writeln!(serial::Serial, "bluetooth: adapter {:04x}:{:02x}{:02x}", vendor, q, p);
    s.adapter = Some(vendor);
    sched::wake_jsh();
    true
}

/// The adapter is gone.
pub fn unplugged() {
    if let Some((h, w)) = host() {
        h.set(false, w);
    }
    let s = state();
    (s.adapter, s.on) = (None, false);
    crate::ui::bluetooth_changed();
}

/// It stopped working.
pub fn broken() {
    if let Some((h, w)) = host() {
        h.broken(w);
    }
}

/// What came from the endpoint for events, or for data.
pub fn said(data: bool, bytes: &[u8]) {
    let Some((h, w)) = host() else { return };
    let Some(m) = state().memory.as_mut() else { return };
    let good = if data { m.data.add(bytes, |p| h.data(p, w)) } else { m.events.add(bytes, |p| h.event(p, w)) };
    if !good {
        h.broken(w);
    }
}

/// From the timer, while there is an adapter. Then its driver takes what is
/// to be sent.
pub fn tick(now: u64) {
    let Some((h, w)) = host() else { return };
    h.tick(now, w);
    for n in (0..input::MAX as u8).filter(|n| w.0 >> n & 1 == 1) {
        if let Some((id, bytes, len)) = input::lights(n) {
            // Its number goes apart.
            h.tell(n, false, id, &bytes[(id != 0) as usize..len]);
        }
        let told = &mut w.1[n as usize];
        if *told < input::MODES as u8 {
            if let Some((id, bytes, len)) = input::modes(n, *told as usize) {
                h.tell(n, true, id, &bytes[(id != 0) as usize..len]);
            }
            *told += 1;
        }
    }
    if h.wants_care() {
        sched::wake_jsh();
    }
}

/// Every timer tick: keeps headphones playing what `mix` gives, as
/// `Host::play`. None if there are none.
pub fn play(volume: Option<u8>, mix: &mut dyn FnMut(&mut [i16], u8)) -> Option<Heard> {
    host()?.0.play(clock::us_since(0), volume, mix)
}

pub fn next_command() -> Option<Command> {
    host()?.0.next_command()
}

pub fn next_data(b: &mut [u8; ACL_MAX]) -> Option<usize> {
    host()?.0.next_data(b)
}

/// Called by jsh's task: starts an adapter just plugged in, saves the paired
/// devices when they changed, and shows what did.
pub fn poll() {
    let s = state();
    if let Some(on) = sound::news() {
        // Said when headphones come, and when they go.
        let name = host().and_then(|(h, _)| h.plays()).filter(|_| on);
        if on || core::mem::take(&mut s.played) {
            crate::ui::notes::own(key!("sound output"), name.as_ref().map(|n| n.as_str()).or(sound::name()).unwrap_or(""), "");
        }
        s.played = on;
        crate::ui::bluetooth_changed();
    }
    if let Some(vendor) = s.adapter.filter(|_| !s.on) {
        if s.memory.is_none() {
            let frames = process::frames();
            let n = (size_of::<Memory>() as u64).div_ceil(PAGE);
            let Some(at) = frames.alloc_big(n) else {
                serial::write_str("bluetooth: not enough memory\n");
                s.adapter = None;
                return;
            };
            let m = (at + frames.user_offset(at)) as *mut Memory;
            // SAFETY: fresh frames, kept for good; all zeros is a `Memory`.
            unsafe {
                core::ptr::write_bytes(m as *mut u8, 0, (n * PAGE) as usize);
                s.memory = Some(&mut *m);
            }
        }
        let Some(m) = s.memory.as_mut() else { return };
        let m: *mut Memory = &mut **m;
        // SAFETY: no `Host` is there now, so nothing else has the room.
        let m = unsafe { &mut *m };
        let n = disk::files().read(bonds::PATH, 0, &mut m.text).unwrap_or(0);
        // It may have been taken out during a slow read.
        if s.adapter.is_none() {
            return;
        }
        let text = core::str::from_utf8(&m.text[..n]).unwrap_or("");
        let h = m.host.write(Host::new(&mut m.room, text, vendor));
        jinxed::crypto::wipe(&mut m.text);
        (m.events, m.data) = (Joiner::new(), Joiner::new());
        h.set(h.on, &mut s.outside);
        s.on = true;
    }
    let Some((h, _)) = host() else { return };
    if h.unsaved() {
        if let Some(m) = state().memory.as_mut() {
            let mut out = Text { b: &mut m.text, n: 0 };
            let whole = h.write(&mut out).is_ok();
            let n = out.n;
            if !whole || disk::files().write(bonds::PATH, &m.text[..n]).is_err() {
                h.not_saved();
                serial::write_str("bluetooth: the paired devices were not saved\n");
            }
            jinxed::crypto::wipe(&mut m.text[..n]);
        }
    }
    if h.changed() {
        crate::ui::bluetooth_changed();
    }
}

struct Text<'a> {
    b: &'a mut [u8],
    n: usize,
}

impl Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let to = self.b.get_mut(self.n..self.n + s.len()).ok_or(core::fmt::Error)?;
        to.copy_from_slice(s.as_bytes());
        self.n += s.len();
        Ok(())
    }
}

/// There is an adapter.
pub fn there() -> bool {
    state().adapter.is_some()
}

/// Whether it is on. None with no adapter.
pub fn is_on() -> Option<bool> {
    host().map(|(h, _)| h.on)
}

/// All there is to show: None with no adapter.
pub fn view() -> Option<View> {
    host().map(|(h, _)| h.view())
}

/// What the user wants, from the settings or jsh.
pub fn order(o: Order) -> Result<(), &'static str> {
    let (h, w) = host().ok_or(key!("no bluetooth adapter"))?;
    h.order(o, rng::strong(), w)
}
