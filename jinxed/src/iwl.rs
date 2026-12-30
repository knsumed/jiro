//! Intel's Wi-Fi cards on PCI (`jinxed::wifi::iwl`): the card of this PC, its
//! registers and memory; the station (`air`) is on top.

use core::fmt::{Arguments, Write};
use core::future::Future;
use core::mem::size_of_val;
use core::pin::Pin;
use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::settings::draw::Buf;
use jinxed::wifi::iwl::{self, Card, Host, State};
use jinxed::wifi::station::{Radio, Room};
use lang::key;

use crate::air::{self, known, Id};
use crate::regs::Regs;
use crate::{disk, pci, sched};

const FOLDER: &str = "/arcane/system/firmware/";
/// After Wi-Fi is turned off: the goodbye still goes out.
const GRACE: u64 = 1000;

/// The card, for its driver.
#[derive(Clone, Copy)]
struct Pc {
    regs: Regs,
    dev: pci::Device,
}

impl jinxed::device::Regs for Pc {
    fn r8(&self, at: u64) -> u8 {
        self.regs.r8(at)
    }
    fn w8(&self, at: u64, v: u8) {
        self.regs.w8(at, v)
    }
    fn r16(&self, at: u64) -> u16 {
        self.regs.r16(at)
    }
    fn w16(&self, at: u64, v: u16) {
        self.regs.w16(at, v)
    }
    fn r32(&self, at: u64) -> u32 {
        self.regs.r32(at)
    }
    fn w32(&self, at: u64, v: u32) {
        self.regs.w32(at, v)
    }
    fn delay(&self, us: u32) {
        crate::arch::clock::delay_us(us)
    }
}

impl Host for Pc {
    fn pages(&self, n: u64) -> Option<u64> {
        Regs::frames(crate::process::frames(), n).map(|r| r.0)
    }

    fn master(&self, on: bool) {
        // Its interrupts stay off: it is asked every tick.
        self.dev.write(4, self.dev.read(4) & 0xFFFF & !0b100 | 1 << 10 | 0b10 | (on as u32) << 2);
    }

    fn ltr(&self) -> bool {
        self.dev.capability(0x10).is_some_and(|at| self.dev.read(at + 0x28) & 1 << 10 != 0)
    }

    fn file(&self, name: &str, at: u32, to: &mut [u8]) -> Option<usize> {
        let mut path = Buf::<96>::new();
        let _ = write!(path, "{}{}", FOLDER, name);
        disk::files().read(path.as_str(), at, to).ok().map(|n| n.min(to.len()))
    }

    fn say(&self, line: Arguments) {
        let _ = writeln!(crate::serial::Serial, "wifi: {}", line);
    }

    fn strong(&self) -> bool {
        crate::rng::strong()
    }

    fn random(&self, to: &mut [u8]) {
        crate::rng::bytes(to)
    }
}

struct Mine {
    card: Card<Pc>,
    id: (u16, u16),
    /// The card's life, polled: in its own frames, kept for the next one.
    task: Option<Pin<&'static mut dyn Future<Output = ()>>>,
    room: Option<u64>,
    /// Where the station keeps frames of a block, kept for the next one.
    kept: Option<u64>,
    /// The station is this card's.
    runs: bool,
    /// Wi-Fi was on then.
    on: u64,
    /// Its time is now: a file it reads may wait, and all else goes on.
    busy: bool,
}

static mut MINE: Option<Mine> = None;

fn mine() -> Option<&'static mut Mine> {
    // SAFETY: set once, at boot; borrows are short and jinxed runs one thing
    // at a time (`busy` for the long one).
    unsafe { (*addr_of_mut!(MINE)).as_mut() }
}

/// Finds the card, for good: it starts with the first `step`.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    if mine().is_some() {
        return;
    }
    let of = |d: &pci::Device| d.vendor_device().0 == 0x8086 && iwl::name(d.vendor_device().1).is_some();
    let Some(dev) = pci::devices().find(of) else { return };
    let Some(regs) = Regs::map(&dev, 0, 0, 0x2000, frames, ram) else {
        let _ = writeln!(crate::serial::Serial, "wifi: Intel's card has no registers");
        return;
    };
    let pc = Pc { regs, dev };
    pc.master(false);
    // As every driver does: else sleep states of the processor break its
    // transfers.
    dev.write(0x40, dev.read(0x40) & !0xFF00);
    let id = dev.vendor_device();
    unsafe { *addr_of_mut!(MINE) = Some(Mine { card: Card::new(pc, id.1), id, task: None, room: None, kept: None, runs: false, on: 0, busy: false }) };
}

/// `air::step`, for this card; `alone` without an adapter that goes first:
/// else it says goodbye and turns itself off.
pub fn step(alone: bool, deliver: &mut dyn FnMut(&[u8])) -> bool {
    let Some(m) = mine().filter(|m| !m.busy) else { return false };
    let now = sched::now_ms();
    if alone && known().on {
        m.on = now;
    }
    m.card.want(alone && m.on != 0 && now <= m.on + GRACE);
    if m.task.is_none() {
        // SAFETY: `MINE` is never moved or dropped.
        let card: &'static Card<Pc> = unsafe { &*core::ptr::addr_of!(m.card) };
        let life = iwl::run(card);
        m.room = m.room.or_else(|| crate::process::frames().alloc_contiguous((size_of_val(&life) as u64).div_ceil(PAGE)));
        m.task = m.room.map(|at| air::put(at, life));
    }
    let Some(task) = m.task.as_mut() else { return false };
    let works = alone && matches!(m.card.state(), State::Works | State::Off | State::Starting);
    let mac = m.card.who().filter(|_| works).map(|w| w.0);
    if core::mem::replace(&mut m.runs, mac.is_some()) && mac.is_none() {
        air::off();
    }
    m.busy = true;
    let changed = match mac {
        Some(mac) => air::work(m.id, "iwx (wi-fi)", mac, now, &mut &m.card, |st, air| {
            if st.room.is_none() && m.card.takes_blocks() {
                m.kept = m.kept.or_else(|| Regs::frames(crate::process::frames(), (size_of::<Room>() as u64).div_ceil(PAGE)).map(|r| r.0));
                // SAFETY: frames of its own, identity-mapped and all bytes;
                // the station before this one, which had them, is gone.
                st.room = m.kept.map(|at| unsafe { &mut *(at as *mut Room) });
            }
            m.card.tick(now, task.as_mut(), &mut |f, signal, channel| {
                crate::rng::stir(signal as u64 ^ (f.len() as u64) << 8, true);
                st.receive(f, channel, signal, now, air, deliver);
            });
            st.late(now, air, deliver);
        }),
        None => {
            m.card.tick(now, task.as_mut(), &mut |_, _, _| {});
            false
        }
    };
    m.busy = false;
    changed
}

/// Before a sleep of the PC: it starts from nothing after it.
pub fn stop() {
    let Some(m) = mine() else { return };
    m.card.stop();
    m.task = None;
    if core::mem::replace(&mut m.runs, false) {
        air::off();
    }
}

/// `f` with the way to the card, if it runs.
pub fn with(f: &mut dyn FnMut(&mut dyn Radio)) {
    if let Some(m) = mine().filter(|m| m.runs) {
        f(&mut &m.card);
    }
}

/// Whether the station is this card's.
pub fn runs() -> bool {
    mine().is_some_and(|m| m.runs)
}

/// It reads a file, which may take a while: the station is not to be touched.
pub fn busy() -> bool {
    mine().is_some_and(|m| m.busy)
}

pub fn there() -> bool {
    mine().is_some()
}

/// Why it does not work, and what that is about. None without such a card.
pub fn lack(what: &mut Buf<64>) -> Option<&'static str> {
    let m = mine()?;
    Some(match m.card.state() {
        State::NoFile(file) => {
            let _ = write!(what, " {}", file);
            key!("a file for the adapter is missing:")
        }
        State::Broken(why) => {
            let _ = write!(what, " {}", why);
            key!("the Wi-Fi adapter stopped working:")
        }
        State::Unknown => {
            let _ = write!(what, " Intel {}", Id(m.id));
            key!("this Wi-Fi card is not supported yet:")
        }
        State::Switch => key!("a switch or a key of this PC keeps Wi-Fi off"),
        _ => key!("the Wi-Fi adapter is starting"),
    })
}

/// Feature `iwl-files`, for the boot tests alone: the smallest and the largest
/// of Intel's files, unpacked as for a card.
#[cfg(feature = "iwl-files")]
pub fn check(log: &mut dyn Write) {
    let Some(dev) = pci::devices().next() else { return };
    // Nothing here reads or writes registers.
    let card = Card::new(Pc { regs: Regs(0), dev }, 0);
    for name in ["iwlwifi-3160-17.ucode", "iwlwifi-8265-36.ucode"] {
        let start = crate::rng::tsc();
        let _ = match card.whole(name) {
            Some(b) => {
                let _ = write!(log, "iwl-files: {name}, {} bytes, ", b.len());
                jinxed::sha256::digest(b).iter().for_each(|b| _ = write!(log, "{b:02x}"));
                writeln!(log, ", {} ms", crate::arch::clock::us_since(start) / 1000)
            }
            None => writeln!(log, "iwl-files: {name} DAMAGED"),
        };
    }
}
