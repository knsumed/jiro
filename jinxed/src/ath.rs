//! Atheros' cards on PCI and PCI Express: the first one of this PC, its
//! registers and memory, for `jinxed::wifi::ath9k::pci`, which knows the
//! chip; the station (`air`) is on top. Everything runs from `step`, once a
//! tick. These cards need no file.

use core::fmt::Write;
use core::future::Future;
use core::mem::size_of_val;
use core::pin::Pin;
use core::ptr::{addr_of_mut, NonNull};
use core::task::{Context, Waker};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::wifi::ath9k::pci::{self as ath9k, Card};
use jinxed::wifi::mediatek::Falls;
use jinxed::wifi::station::{Block, Peer, Radio};

use crate::air::{self, trouble, Id, Trouble};
use crate::arch::clock;
use crate::nics::zeroed;
use crate::regs::Regs;
use crate::rng::tsc;
use crate::{pci, sched};

/// How long a tick may take (µs) for what has to be waited for.
const WORK_US: u64 = 200_000 / crate::arch::pit::HZ;

struct Mine {
    dev: pci::Device,
    regs: Regs,
    mem: u64,
    /// In a frame of its own, which is kept: `task` holds on to it.
    card: NonNull<Card<Regs>>,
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
    let Some(dev) = pci::devices().find(|d| ath9k::is_it(d.vendor_device().0, d.vendor_device().1)) else { return };
    let mut ready = || {
        let regs = Regs::map(&dev, 0, 0, ath9k::window(dev.vendor_device().1), frames, ram)?;
        let mem = zeroed(frames, (ath9k::MEM).div_ceil(PAGE))?;
        let card = NonNull::new(frames.alloc_contiguous((size_of::<Card<Regs>>() as u64).div_ceil(PAGE))? as *mut Card<Regs>)?;
        Some(Mine { dev, regs, mem, card, task: None, room: None, at: 0, falls: Falls::new() })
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
    }
    (m.at, m.falls) = (0, Falls::new());
}

impl Mine {
    fn chip(&self) -> Option<&'static Card<Regs>> {
        // SAFETY: written before `task` was made, see `begin`.
        self.task.is_some().then(|| unsafe { self.card.as_ref() })
    }

    fn begin(&mut self, now: u64) {
        self.task = None;
        air::off();
        // Its rings may be those of the last time until it was reset.
        master(&self.dev, false);
        // SAFETY: a frame of its own, identity-mapped and kept for good; the
        // only one who held on to it was `task`. All in it are cells.
        let card: &'static Card<Regs> = unsafe {
            self.card.write(Card::new(self.regs, self.mem, self.dev.vendor_device().1));
            self.card.as_ref()
        };
        // A line that sleeps would stop its registers.
        self.dev.line_awake();
        // The firmware may have left it a time to give up a transfer after,
        // which its chip does not get over (ath_pci_probe).
        self.dev.write(0x40, self.dev.read(0x40) & !0xFF00);
        card.set_now(now);
        let life = ath9k::run(card);
        self.room = self.room.or_else(|| crate::process::frames().alloc_contiguous((size_of_val(&life) as u64).div_ceil(PAGE)));
        self.task = self.room.map(|at| air::put(at, life));
        if self.task.is_none() {
            trouble(Trouble::Broken("no memory"));
            self.at = u64::MAX;
        }
    }

    /// The card's time. False: it stopped.
    fn serve(&mut self) -> bool {
        let (Some(card), Some(task)) = (self.chip(), self.task.as_mut()) else { return false };
        let start = tsc();
        loop {
            let over = task.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready();
            if over || card.fault().is_some() {
                return false;
            }
            master(&self.dev, card.master.get());
            if !card.busy.get() || clock::us_since(start) > WORK_US {
                return true;
            }
        }
    }

    /// It stopped: the log has what somebody needs who looks for the cause.
    fn broken(&mut self, now: u64) {
        let mut log = crate::serial::Serial;
        let id = Id(self.dev.vendor_device());
        let card = self.chip();
        let why = card.and_then(|c| c.fault()).unwrap_or("it ended");
        let _ = write!(log, "wifi: {} stopped: {} (", id, why);
        if let Some(c) = card {
            let _ = write!(log, "chip {:x}, {} times, {}", c.chip.get(), c.falls.get(), c.note.get());
        }
        let _ = writeln!(log, "). To have it corrected, send this line to arcane's makers.");
        trouble(Trouble::Broken(why));
        self.at = self.falls.again(now).unwrap_or(u64::MAX);
        if self.at == u64::MAX {
            let _ = writeln!(log, "wifi: {} stopped too often, it stays off until a sleep or a restart", id);
        }
        self.task = None;
        master(&self.dev, false);
        air::off();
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
    if let Some(c) = m.chip() {
        c.set_now(now);
    }
    if !m.serve() {
        m.broken(now);
        return false;
    }
    if m.chip().is_some_and(|c| c.dark.get()) {
        if air::troubled() != Trouble::Dark {
            trouble(Trouble::Dark);
            air::off();
        }
        return false;
    }
    let Some((card, mac)) = m.chip().and_then(|c| Some((c, c.mac()?))) else { return false };
    trouble(Trouble::None);
    air::work(m.dev.vendor_device(), "ath9k (wi-fi)", mac, now, &mut Way(card), |st, air| {
        air.0.heard(|f, signal, channel| {
            crate::rng::stir(signal as u64 ^ (f.len() as u64) << 8, true);
            st.receive(f, channel, signal, now, air, deliver)
        })
    })
}

/// `f` with the way to the card, if it runs.
pub fn with(f: &mut dyn FnMut(&mut dyn Radio)) {
    if let Some(card) = mine().and_then(|m| m.chip()) {
        f(&mut Way(card));
    }
}

/// The station's way to the card.
#[derive(Clone, Copy)]
struct Way(&'static Card<Regs>);

impl Radio for Way {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        self.0.tune(channel, peer)
    }

    fn ready(&self) -> bool {
        self.0.ready()
    }

    fn send(&mut self, frame: &[u8], data: bool) -> bool {
        self.0.send(frame, data)
    }

    fn has_room(&self) -> bool {
        self.0.has_room()
    }

    fn strong(&self) -> bool {
        crate::rng::strong()
    }

    fn random(&mut self, out: &mut [u8]) {
        crate::rng::bytes(out);
    }

    fn after(&self, channel: u8) -> Option<u8> {
        self.0.after(channel)
    }

    fn asks(&self, channel: u8) -> bool {
        self.0.asks(channel)
    }

    fn leave(&mut self) {
        self.0.leave()
    }

    fn n(&self, channel: u8) -> bool {
        self.0.n(channel)
    }

    fn streams(&self) -> usize {
        self.0.streams()
    }

    /// The chip answers blocks of frames by itself, without being told.
    fn block(&mut self, _lane: usize, _what: Option<Block>) -> bool {
        true
    }

    fn blocks(&self, _lane: usize) -> Option<bool> {
        Some(true)
    }
}
