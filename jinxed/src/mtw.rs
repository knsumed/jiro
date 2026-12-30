//! MediaTek's cards on PCI Express: the first one of this PC, its registers
//! and memory, for `jinxed::wifi::mediatek`, which knows the chip;
//! the station (`air`) is on top. Everything runs from `step`, once a tick.

use core::fmt::Write;
use core::future::Future;
use core::mem::{size_of, size_of_val};
use core::pin::Pin;
use core::ptr::{addr_of_mut, NonNull};
use core::task::{Context, Waker};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::wifi::mediatek::{self, pci::Card, Bus, Falls, Model, Op, Wires, CHUNK};
use jinxed::wifi::station::{Peer, Radio};

use crate::air::{self, trouble, Id, Trouble};
use crate::arch::clock;
use crate::nics::zeroed;
use crate::regs::Regs;
use crate::rng::tsc;
use crate::{pci, sched};

/// As for Realtek's (`rtw`): when the file is looked for again, when a card
/// that stopped starts again, and how long a tick may take (µs) while it
/// starts and later.
const RETRY_MS: u64 = 3000;
const AGAIN_MS: u64 = 60_000;
const START_US: u64 = 400_000 / crate::arch::pit::HZ;
const WORK_US: u64 = 200_000 / crate::arch::pit::HZ;

struct Mine {
    dev: pci::Device,
    model: Model,
    card: Card<Regs>,
    /// In their own frames, which are kept: `task` holds on to the first.
    bus: NonNull<Bus>,
    task: Option<Pin<&'static mut dyn Future<Output = ()>>>,
    room: Option<u64>,
    /// It starts then, if it does not run.
    at: u64,
    falls: Falls,
}

static mut MINE: Option<Mine> = None;

fn mine() -> Option<&'static mut Mine> {
    // SAFETY: set once, at boot; borrows are short and jinxed runs one thing
    // at a time.
    unsafe { (*addr_of_mut!(MINE)).as_mut() }
}

/// Finds the card, for good: it starts with the first `step`.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    if mine().is_some() {
        return;
    }
    let found = pci::devices().find_map(|d| mediatek::pci::card(d.vendor_device().0, d.vendor_device().1).map(|m| (d, m)));
    let Some((dev, model)) = found else { return };
    let pages = |n: usize| (n as u64).div_ceil(PAGE);
    let mut ready = || {
        let regs = Regs::map(&dev, 0, 0, mediatek::pci::WINDOW, frames, ram)?;
        let mem = zeroed(frames, pages(mediatek::pci::MEM as usize))?;
        let bus = NonNull::new(frames.alloc_contiguous(pages(size_of::<Bus>()))? as *mut Bus)?;
        Some(Mine { dev, model, card: Card::new(regs, mem), bus, task: None, room: None, at: 0, falls: Falls::new() })
    };
    match ready() {
        Some(m) => {
            master(&dev, false);
            unsafe { *addr_of_mut!(MINE) = Some(m) };
        }
        None => {
            let _ = writeln!(crate::serial::Serial, "wifi: {} has no registers, or there is no memory for it", Id(dev.vendor_device()));
        }
    }
}

/// Whether it may use the PC's memory. It never interrupts.
fn master(dev: &pci::Device, on: bool) {
    dev.write(4, dev.read(4) & 0xFFFF & !0b100 | 1 << 10 | 0b10 | (on as u32) << 2);
}

pub fn there() -> bool {
    mine().is_some()
}

pub fn runs() -> bool {
    mine().is_some_and(|m| m.task.is_some())
}

/// It uses the PC's memory no more, and starts from nothing with the next
/// `step`: before a sleep, and when an adapter on USB takes its place.
pub fn stop() {
    let Some(m) = mine() else { return };
    master(&m.dev, false);
    if m.task.take().is_some() {
        air::off();
        air::packed();
    }
    (m.at, m.falls) = (0, Falls::new());
}

impl Mine {
    fn chip(&self) -> Option<&'static Bus> {
        // SAFETY: written before `task` was made, see `begin`.
        self.task.is_some().then(|| unsafe { self.bus.as_ref() })
    }

    fn begin(&mut self, now: u64) {
        self.task = None;
        air::off();
        self.card.bad.set(false);
        // SAFETY: frames of its own, identity-mapped and kept for good; the
        // only one who held on to them was `task`. All in it are cells.
        let bus: &'static Bus = unsafe {
            self.bus.write(Bus::new(self.model, Wires::Pci));
            self.bus.as_ref()
        };
        // Its state as after the power came: what it did before may still be
        // in its registers, but it cannot reach memory until `Rings`.
        master(&self.dev, false);
        // A line that sleeps would stop its registers.
        self.dev.line_awake();
        bus.set_now(now);
        let life = mediatek::run(bus);
        self.room = self.room.or_else(|| crate::process::frames().alloc_contiguous((size_of_val(&life) as u64).div_ceil(PAGE)));
        self.task = self.room.map(|at| air::put(at, life));
        if self.task.is_none() {
            trouble(Trouble::Broken("no memory"));
        }
        self.at = now + AGAIN_MS;
    }

    /// What the chip asks for, one thing after the other. False: it stopped.
    fn serve(&mut self) -> bool {
        let (Some(chip), Some(task)) = (self.chip(), self.task.as_mut()) else { return false };
        let start = tsc();
        let budget = if chip.mac().is_some() { WORK_US } else { START_US };
        let mut buf = [0; CHUNK];
        // Once it works, `step` takes its answers together with the frames.
        let starts = chip.mac().is_none();
        while clock::us_since(start) <= budget {
            if starts {
                self.card.heard(chip.now(), |b| chip.heard(b, |_, _, _| {}));
            }
            let over = task.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready();
            if over || chip.fault().is_some() {
                return false;
            }
            let Some(op) = chip.take(&mut buf) else { return true };
            match op {
                Op::Length(name) => {
                    let len = air::unpack(name).map(u32::to_le_bytes);
                    chip.done(Some(len.as_ref().map_or(&[], |l| &l[..])));
                }
                Op::File(name, at) => {
                    let b = air::unpacked(name, at);
                    chip.done(Some(&b[..b.len().min(CHUNK)]));
                }
                Op::Wait(us) => {
                    clock::delay_us(us.min(1000));
                    chip.done(Some(&[]));
                }
                _ => {
                    let n = if let Op::Send(_, n) = op { n } else { 0 };
                    self.card.serve(chip, op, &buf[..n]);
                    if op == Op::Rings {
                        // Not before: it may have had other rings.
                        master(&self.dev, true);
                    }
                }
            }
        }
        true
    }

    /// It stopped: the log has what somebody needs who looks for the cause.
    fn broken(&mut self, now: u64) {
        let mut log = crate::serial::Serial;
        let id = Id(self.dev.vendor_device());
        let chip = self.chip();
        if let Some(file) = chip.and_then(|c| c.lacks()) {
            if air::troubled() != Trouble::NoProgram(file) {
                let _ = writeln!(log, "wifi: {} needs {}, which is not on the disk (tools/make-wifi-mediatek.sh gets it)", id, file);
            }
            trouble(Trouble::NoProgram(file));
            self.at = now + RETRY_MS;
        } else {
            let why = chip.and_then(|c| c.fault()).unwrap_or("its rings are out of order");
            let _ = write!(log, "wifi: {} stopped: {} (", id, why);
            if let Some(c) = chip {
                c.report(&mut log);
            }
            let _ = writeln!(log, "). To have it corrected, send this line to arcane's makers.");
            trouble(Trouble::Broken(why));
            self.at = self.falls.again(now).unwrap_or(u64::MAX);
            if self.at == u64::MAX {
                let _ = writeln!(log, "wifi: {} stopped too often, it stays off until a sleep or a restart", id);
            }
        }
        self.task = None;
        master(&self.dev, false);
        air::off();
        air::packed();
    }
}

/// `air::step`, for this card.
pub fn step(deliver: &mut dyn FnMut(&[u8])) -> bool {
    let Some(m) = mine() else { return false };
    let now = sched::now_ms();
    if m.task.is_none() {
        if now >= m.at {
            m.begin(now);
        }
        return false;
    }
    if let Some(b) = m.chip() {
        b.set_now(now);
    }
    if !m.serve() || m.card.bad.get() {
        m.broken(now);
        return false;
    }
    let Some((chip, mac)) = m.chip().and_then(|b| Some((b, b.mac()?))) else { return false };
    trouble(Trouble::None);
    air::packed();
    let (id, name) = (m.dev.vendor_device(), chip.model().name());
    air::work(id, name, mac, now, &mut Way { chip, card: &m.card }, |st, air| {
        let (chip, card) = (air.chip, air.card);
        let goes = card.heard(now, |bytes| {
            chip.heard(bytes, |f, signal, channel| {
                crate::rng::stir(signal as u64 ^ (f.len() as u64) << 8, true);
                st.receive(f, channel, signal, now, air, deliver)
            })
        });
        if !goes {
            chip.fail("frames do not go out any more");
        }
    })
}

/// `f` with the way to the card, if it runs.
pub fn with(f: &mut dyn FnMut(&mut dyn Radio)) {
    let Some(m) = mine().filter(|m| m.task.is_some()) else { return };
    if let Some(chip) = m.chip() {
        f(&mut Way { chip, card: &m.card });
    }
}

/// The station's way to the card.
struct Way<'a> {
    chip: &'a Bus,
    card: &'a Card<Regs>,
}

impl Radio for Way<'_> {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        self.chip.tune(channel, peer)
    }

    fn ready(&self) -> bool {
        self.chip.ready()
    }

    fn send(&mut self, frame: &[u8], data: bool) -> bool {
        self.chip.describe(frame, data).is_some_and(|d| self.card.send(&d, frame, self.chip.now()))
    }

    fn has_room(&self) -> bool {
        self.chip.has_room() && self.card.has_room()
    }

    fn strong(&self) -> bool {
        crate::rng::strong()
    }

    fn random(&mut self, out: &mut [u8]) {
        crate::rng::bytes(out);
    }

    fn after(&self, channel: u8) -> Option<u8> {
        self.chip.after(channel)
    }

    fn asks(&self, channel: u8) -> bool {
        self.chip.asks(channel)
    }

    fn leave(&mut self) {
        self.chip.leave()
    }
}
