//! Bluetooth: `jinxed::bt` is the whole of it but the wires. A USB
//! controller's driver (`xhci::bt`, `hcd`) finds the adapter, brings what it
//! says, and takes what it is told; here is the rest: the paired devices'
//! file, which jsh's task reads and writes (the timer may not wait for a
//! disk), the adapter's firmware, which it reads too, and the inputs, as if
//! they were on USB.
//! Its memory is taken when the first adapter is plugged in, and kept.

use core::fmt::{Arguments, Write};
use core::future::Future;
use core::pin::Pin;
use core::ptr::addr_of_mut;
use core::task::{Context, Poll, Waker};

use jinxed::bt::avrcp::Said;
use jinxed::bt::firmware::{self, Fault, Id, Port};
use jinxed::bt::hci::Joiner;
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
    /// Events that come the way data does, while it gets its firmware.
    late: Joiner<257, false>,
}

type Load = Pin<&'static mut dyn Future<Output = Result<(), Fault>>>;

struct State {
    adapter: Option<Id>,
    /// Its driver can carry voice as it is, and mSBC.
    voice: (bool, bool),
    /// Counts the adapters.
    gen: u32,
    /// Its firmware is on its way: `load` hands it over `port`, both in
    /// frames of their own; but while it does, `load` is None.
    loading: bool,
    load: Option<Load>,
    port: Option<&'static Port>,
    /// It has no firmware: turned on again, it gets another try.
    bare: bool,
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

static mut STATE: State = State { adapter: None, voice: (false, false), gen: 0, loading: false, load: None, port: None, bare: false, on: false, memory: None, outside: Outside(0, [0; input::MAX]), played: false };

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

/// What its firmware's loader needs of jinxed.
struct Files;

impl firmware::Outside for Files {
    fn read(&self, path: &str, at: u32, into: &mut [u8]) -> Option<usize> {
        disk::files().read(path, at, into).ok()
    }

    fn log(&self, line: Arguments) {
        let _ = writeln!(serial::Serial, "{}", line);
    }
}

/// How long (us) jsh's task goes on with the loading at once: half a tick.
/// An adapter takes hundreds of KiB in pieces of 252 bytes, each answered.
const BURST_US: u64 = 500_000 / crate::arch::pit::HZ;

impl State {
    /// Begins to hand the adapter its firmware.
    fn begin(&mut self, id: Id) -> Option<()> {
        (self.load, self.loading, self.bare) = (None, true, false);
        let at = match self.port {
            Some(p) => p as *const Port as *mut Port,
            None => {
                let at = process::frames().alloc_contiguous((size_of::<Port>() as u64).div_ceil(PAGE))?;
                at as *mut Port
            }
        };
        // SAFETY: frames of its own, identity-mapped, kept for good; and
        // nobody has the port, now that there is no load.
        let port: &'static Port = unsafe {
            at.write(Port::new(&Files));
            &*at
        };
        self.port = Some(port);
        port.set_now(sched::now_ms());
        self.load = Some(put(firmware::run(port, id))?);
        Some(())
    }
}

/// The loader's life, in frames of its own.
fn put<F: Future<Output = Result<(), Fault>> + 'static>(life: F) -> Option<Load> {
    static mut ROOM: Option<u64> = None;
    // SAFETY: jinxed runs one thing at a time.
    let room = unsafe { &mut *addr_of_mut!(ROOM) };
    if room.is_none() {
        *room = Some(process::frames().alloc_contiguous((size_of::<F>() as u64).div_ceil(PAGE))?);
    }
    let at = (*room)? as *mut F;
    // SAFETY: there is one kind of life, so it is big enough; the one before
    // is gone, and it stays there until it is dropped.
    unsafe {
        at.write(life);
        Some(Pin::new_unchecked(&mut *at))
    }
}

/// The port, while the adapter gets its firmware.
fn port() -> Option<&'static Port> {
    let s = state();
    s.port.filter(|_| s.loading)
}

/// That is over: it worked, or not.
fn loaded(end: Result<(), Fault>) {
    let s = state();
    (s.loading, s.load, s.bare) = (false, None, end.is_err());
    if let Some(m) = s.memory.as_mut() {
        (m.events, m.data, m.late) = (Joiner::new(), Joiner::new(), Joiner::new());
    }
    let Some((h, w)) = host() else { return };
    match end {
        Ok(()) => h.set(h.on, w),
        Err(why) => h.bare(why, w),
    }
}

/// Goes on with it, for `BURST_US` at most.
fn load() {
    let start = clock::us_since(0);
    while clock::us_since(0) - start < BURST_US {
        let s = state();
        let (Some(p), Some(mut l)) = (port(), s.load.take()) else { return };
        let gen = s.gen;
        p.set_now(sched::now_ms());
        // It reads files: the timer may take the adapter away meanwhile.
        let end = l.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        let s = state();
        if s.gen != gen || !s.loading {
            return;
        }
        if let Poll::Ready(end) = end {
            return loaded(end);
        }
        s.load = Some(l);
        crate::hcd::radio_pump(sched::now_ms());
        crate::xhci::radio_pump(sched::now_ms());
        clock::delay_us(firmware::REST_US as u32);
    }
}

/// A driver has an adapter, and can carry `voice`: as it is, and as mSBC.
/// False if there is one already.
pub fn plugged(id: Id, voice: (bool, bool)) -> bool {
    let s = state();
    if s.adapter.is_some() {
        return false;
    }
    let _ = writeln!(serial::Serial, "bluetooth: adapter {:04x}:{:04x}", id.vendor, id.product);
    (s.adapter, s.voice, s.gen) = (Some(id), voice, s.gen + 1);
    sched::wake_jsh();
    true
}

/// The adapter is gone.
pub fn unplugged() {
    if let Some((h, w)) = host() {
        h.set(false, w);
    }
    let s = state();
    (s.adapter, s.on, s.loading, s.load) = (None, false, false, None);
    crate::ui::bluetooth_changed();
}

/// It stopped working.
pub fn broken() {
    if state().loading {
        return loaded(Err(Fault::Silent));
    }
    if let Some((h, w)) = host() {
        h.broken(w);
    }
}

/// What came from the endpoint for events, or for data.
pub fn said(data: bool, bytes: &[u8]) {
    let Some((h, w)) = host() else { return };
    let Some(m) = state().memory.as_mut() else { return };
    if let Some(p) = port() {
        // What is no event is not answered, and the loader gives up.
        let _ = if data { m.late.add(bytes, |e| p.event(e)) } else { m.events.add(bytes, |e| p.event(e)) };
        return;
    }
    let good = if data { m.data.add(bytes, |p| h.data(p, w)) } else { m.events.add(bytes, |p| h.event(p, w)) };
    if !good {
        h.broken(w);
    }
}

/// From the timer, while there is an adapter. Then its driver takes what is
/// to be sent.
pub fn tick(now: u64) {
    if state().loading {
        return sched::wake_jsh();
    }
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

/// Every timer tick, as `usb::record`: the microphone of a headset. `held`:
/// a program that listened may go on.
pub fn record(listen: bool, held: bool, mut hear: impl FnMut(&[i16])) -> bool {
    host().is_some_and(|(h, w)| h.record(listen, held, &mut hear, w))
}

pub fn hears() -> bool {
    host().is_some_and(|(h, _)| h.hears())
}

/// The adapter's link for voice, while there is one: its number, and
/// whether it is mSBC.
pub fn voice() -> Option<(u16, bool)> {
    host()?.0.voice()
}

pub fn next_voice(b: &mut [u8]) {
    match host() {
        Some((h, _)) => h.next_voice(b),
        None => b.fill(0),
    }
}

pub fn heard_voice(b: &[u8], whole: bool) {
    if let Some((h, _)) = host() {
        h.heard_voice(b, whole);
    }
}

/// The next request for endpoint 0: its first 8 bytes. What goes with them
/// is put in `into`; `ended` is to be called then.
pub fn next_request(into: &mut [u8; firmware::OUT]) -> Option<u64> {
    if let Some(p) = port() {
        return p.next_control(into);
    }
    let c = host()?.0.next_command()?;
    into[..c.len()].copy_from_slice(&c);
    Some(0x20 | (c.len() as u64) << 48)
}

/// It did: with what came, if it asked for something; None if it was
/// refused. False if the adapter cannot go on after that.
pub fn ended(got: Option<&[u8]>) -> bool {
    match port() {
        Some(p) => {
            p.ended(got);
            true
        }
        None => got.is_some(),
    }
}

pub fn next_data(b: &mut [u8; ACL_MAX]) -> Option<usize> {
    if let Some(p) = port() {
        return p.next_data(b);
    }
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
    if let Some(id) = s.adapter.filter(|_| !s.on) {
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
        let gen = s.gen;
        let n = disk::files().read(bonds::PATH, 0, &mut m.text).unwrap_or(0);
        // It may have been taken out during a slow read.
        if s.gen != gen || s.adapter.is_none() {
            return;
        }
        let text = core::str::from_utf8(&m.text[..n]).unwrap_or("");
        let h = m.host.write(Host::new(&mut m.room, text));
        jinxed::crypto::wipe(&mut m.text);
        (m.events, m.data, m.late) = (Joiner::new(), Joiner::new(), Joiner::new());
        h.prepare();
        s.on = true;
        h.carries(s.voice.0, s.voice.1);
        start(id);
    }
    if s.loading {
        load();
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

fn start(id: Id) {
    if state().begin(id).is_none() {
        serial::write_str("bluetooth: not enough memory\n");
        loaded(Err(Fault::Silent));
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
    let s = state();
    let again = s.adapter.filter(|_| s.bare && !s.loading);
    h.order(o, rng::strong(), w)?;
    if let (Order::On(true), Some(id)) = (o, again) {
        h.prepare();
        start(id);
        sched::wake_jsh();
    }
    Ok(())
}
