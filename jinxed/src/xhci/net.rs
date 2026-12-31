//! A phone that shares its connection, or an Ethernet adapter, on USB: one
//! at a time. What they say is in `jinxed::usb::net`; `netdev` moves frames.

use jinxed::net::Mac;
use jinxed::usb::adapter::{Adapter, Chip, Wire};
use jinxed::usb::net::{self, rndis, Carry, Kind, Layout, BIG, BUF};
use jinxed::usb::realtek;

use super::*;
use crate::usbbus::next_gen;

/// Transfers waiting for frames, and frames on their way out, two in a page.
const RX: usize = 32;
const TX: usize = 16;
const PAGES: usize = (RX + TX) * BUF / PAGE as usize;
/// Polls (0.1 ms each) after which nothing more is asked of a device that
/// is being set up: everything else waits meanwhile.
const SETUP_POLLS: u64 = 10_000;
/// How long (ms) a device may take no frame while there are some for it.
const STUCK_MS: u64 = 10_000;

pub struct Net {
    /// Which device this is, of all plugged in since boot.
    gen: u32,
    pub slot: u32,
    kind: Kind,
    name: &'static str,
    layout: Layout,
    mac: Mac,
    dci_in: u32,
    dci_out: u32,
    ring_in: Ring,
    ring_out: Ring,
    mps_out: u32,
    pages: [u64; PAGES],
    /// Where each transfer is in its ring (0: none), and for those that
    /// came, how long.
    rx: [(u64, Option<u32>); RX],
    tx: [u64; TX],
    /// The next transfer to come.
    head: usize,
    carry: Carry,
    /// An adapter whose cable jinxed itself looks at: with its endpoint 0
    /// and a page for it.
    adapter: Option<(Adapter, Ring, u64)>,
    count: u16,
    /// Since when it has taken no frame, with no room for more.
    full: Option<u64>,
    /// A transfer failed, or it is stuck: not used until it is plugged in
    /// again.
    dead: bool,
}

impl Net {
    fn buf(&self, i: usize) -> u64 {
        self.pages[i / 2] + (i % 2 * BUF) as u64
    }

    /// How many transfers wait for frames, and how long each is: an AX88179
    /// and Realtek's send up to a page at once.
    fn shape(&self) -> (usize, usize) {
        if matches!(self.kind, Kind::Ax179 | Kind::Realtek) { (RX / 2, BIG) } else { (RX, BUF) }
    }

    fn rx_buf(&self, i: usize) -> u64 {
        self.buf(i * self.shape().1 / BUF)
    }

    fn listen(&mut self, db: u64, i: usize) {
        let at = self.ring_in.push(Trb::new(ring::TYPE_NORMAL, self.rx_buf(i), self.shape().1 as u32, 1 << 5 | 1 << 2));
        self.rx[i] = (at, None);
        wr(db + 4 * self.slot as u64, self.dci_in);
    }

    /// Queues the first transfers.
    pub fn start(&mut self, db: u64) {
        for i in 0..self.shape().0 {
            self.listen(db, i);
        }
    }

    /// Event `t` of its slot.
    pub fn handle(&mut self, t: Trb) {
        if t.param == 0 {
            return;
        }
        let ok = t.code() == 1 || t.code() == 13;
        let size = self.shape().1 as u32;
        if t.endpoint() == self.dci_in {
            let Some(r) = self.rx.iter_mut().find(|r| r.0 == t.param && r.1.is_none()) else { return };
            r.1 = Some(size.saturating_sub(t.status & 0xFF_FFFF));
        } else if t.endpoint() == self.dci_out {
            let Some(at) = self.tx.iter_mut().find(|at| **at == t.param) else { return };
            *at = 0;
            self.full = None;
        } else {
            return;
        }
        self.dead |= !ok;
    }
}

/// Endpoint 0 of an adapter; what is asked and answered is at `buf`.
struct Zero<'a> {
    x: &'a mut Xhci,
    ep0: &'a mut Ring,
    slot: u32,
    buf: u64,
}

impl Wire for Zero<'_> {
    fn read(&mut self, request: u8, value: u16, index: u16, out: &mut [u8]) -> Option<()> {
        let n = out.len() as u16;
        clear(self.buf, n as usize);
        if !self.x.ask(self.ep0, self.slot, setup(0xC0, request, value, index, n), Some((self.buf, n))) {
            return None;
        }
        // SAFETY: the page of these requests, which no transfer writes now.
        unsafe { core::ptr::copy_nonoverlapping(self.buf as *const u8, out.as_mut_ptr(), out.len()) };
        Some(())
    }

    fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Option<()> {
        // SAFETY: as above.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), self.buf as *mut u8, data.len()) };
        let n = data.len() as u16;
        self.x.ask(self.ep0, self.slot, setup(0x40, request, value, index, n), (n > 0).then_some((self.buf, n))).then_some(())
    }

    fn sleep(&mut self, ms: u32) {
        delay(ms);
    }
}

impl Xhci {
    /// One of the adapters that speak only their maker's way: its chip.
    pub(super) fn chip(&mut self, id: Option<(u16, u16)>, buf: u64) -> Option<Chip> {
        let (vendor, product) = id?;
        // `maker` left the device's descriptor there.
        let release = unsafe { read_volatile((buf + 2048 + 12) as *const u16) };
        Chip::find(vendor, product, release)
    }

    /// One of Realtek's of a version that jinxed knows; the others, and one
    /// that did not start, are left to CDC. It is asked in its first
    /// configuration, `config`, the maker's own.
    pub(super) fn realtek(&mut self, id: Option<(u16, u16)>, ep0: &mut Ring, slot: u32, config: u8, buf: u64) -> Option<Chip> {
        id.filter(|id| realtek::known(id.0, id.1) && !self.realtek_failed)?;
        self.net_from = self.total;
        if !self.ask(ep0, slot, setup(0, 9, config as u16, 0, 0), None) {
            return None;
        }
        // The descriptors in the first three quarters of the page stay.
        let version = realtek::version(&mut Zero { x: self, ep0, slot, buf: buf + 3072 })?;
        Some(Chip::Realtek(version))
    }

    /// As `control`; one the device refuses leaves endpoint 0 halted, one
    /// it does not answer leaves it waiting: this starts it again. Nothing
    /// is asked once the device took too long.
    pub(super) fn ask(&mut self, ep0: &mut Ring, slot: u32, packet: u64, data: Option<(u64, u16)>) -> bool {
        if self.late() {
            return false;
        }
        if self.control(ep0, slot, packet, data) {
            return true;
        }
        let target = slot << 24 | 1 << 16;
        if self.command(Trb::new(ring::TYPE_RESET_ENDPOINT, 0, 0, target)).is_none() {
            let _ = self.command(Trb::new(ring::TYPE_STOP_ENDPOINT, 0, 0, target));
        }
        let _ = self.command(Trb::new(ring::TYPE_SET_TR_DEQUEUE, ep0.next(), 0, target));
        false
    }

    fn late(&self) -> bool {
        self.total.wrapping_sub(self.net_from) > SETUP_POLLS
    }

    /// A network device in one of the configurations after the first (the
    /// first is for the maker's own driver in many adapters).
    pub(super) fn find_net(&mut self, ep0: &mut Ring, slot: u32, buf: u64) -> Option<net::Found> {
        self.net_from = self.total;
        clear(buf, 18);
        if !self.ask(ep0, slot, setup(0x80, 6, 0x0100, 0, 18), Some((buf, 18))) {
            return None;
        }
        let n = unsafe { read_volatile((buf + 17) as *const u8) };
        (1..n.min(4) as u16).find_map(|i| {
            clear(buf, 1024);
            let got = self.ask(ep0, slot, setup(0x80, 6, 0x0200 | i, 0, 1024), Some((buf, 1024)));
            got.then(|| net::find(unsafe { core::slice::from_raw_parts(buf as *const u8, 1024) })).flatten()
        })
    }

    /// There is no network device yet, or one that no longer works.
    pub(super) fn net_free(&self) -> bool {
        self.net.as_ref().is_none_or(|n| n.dead)
    }

    /// Network device `f` in `slot`: configured, told to start, and
    /// listened to. `chip`: it speaks its maker's way.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn net(&mut self, frames: &mut FrameAllocator, at: At, slot: u32, f: net::Found, chip: Option<Chip>, input: u64, mut ep0: Ring, buf: u64) -> Option<()> {
        if !self.net_free() {
            return None;
        }
        self.net_from = self.total;
        let (dci_in, dci_out) = (f.bulk_in.0 as u32 * 2 + 1, f.bulk_out.0 as u32 * 2);
        let (mem_in, mem_out) = (self.state.page_for(frames, slot)?, self.state.page_for(frames, slot)?);
        let mut pages = [0; PAGES];
        for p in pages.iter_mut() {
            *p = self.state.page_for(frames, slot)?;
        }
        let ring_in = unsafe { Ring::new(mem_in as *mut Trb, mem_in) };
        let ring_out = unsafe { Ring::new(mem_out as *mut Trb, mem_out) };
        if !self.control(&mut ep0, slot, setup(0, 9, f.config as u16, 0, 0), None) {
            return None;
        }
        self.bulk_pipes(at, slot, input, 0, &[Pipe::plain(dci_in, f.bulk_in.1, &ring_in), Pipe::plain(dci_out, f.bulk_out.1, &ring_out)])?;
        let control = f.control as u16;
        let mut started = None;
        let mut layout = Layout::PLAIN;
        if f.kind == Kind::Ncm {
            // How it wants its blocks, and how long its own may be.
            clear(buf, 28);
            if !self.ask(&mut ep0, slot, setup(0xA1, 0x80, 0, control, 28), Some((buf, 28))) {
                return None;
            }
            layout = Layout::new(unsafe { core::slice::from_raw_parts(buf as *const u8, 28) })?;
            unsafe { write_volatile(buf as *mut u32, BUF as u32) };
            if !self.ask(&mut ep0, slot, setup(0x21, 0x86, 0, control, 4), Some((buf, 4))) {
                return None;
            }
        }
        let mac = if let Some(chip) = chip {
            let mem = self.state.page_for(frames, slot)?;
            let Some(a) = Adapter::start(&mut Zero { x: self, ep0: &mut ep0, slot, buf: mem }, chip, at.speed) else {
                let _ = core::fmt::Write::write_fmt(&mut crate::serial::Serial, format_args!("usb: a network adapter did not start: {}\n", chip.name()));
                // The next time by CDC.
                self.realtek_failed |= matches!(chip, Chip::Realtek(_));
                return None;
            };
            let mac = a.mac();
            started = Some((a, mem));
            mac
        } else if f.kind == Kind::Rndis {
            self.rndis(&mut ep0, slot, control, rndis::INIT, buf)?;
            let mac = self.rndis(&mut ep0, slot, control, rndis::QUERY, buf)?;
            self.rndis(&mut ep0, slot, control, rndis::SET, buf)?;
            rndis::mac(&mac)?
        } else {
            clear(buf, 64);
            // In English, the one language all have.
            if f.mac == 0 || !self.ask(&mut ep0, slot, setup(0x80, 6, 0x0300 | f.mac as u16, 0x0409, 64), Some((buf, 64))) {
                return None;
            }
            net::mac(unsafe { core::slice::from_raw_parts(buf as *const u8, 64) })?
        };
        if f.setting != 0 && !self.ask(&mut ep0, slot, setup(1, 11, f.setting as u16, f.data as u16, 0), None) {
            return None;
        }
        if chip.is_none() && matches!(f.kind, Kind::Ecm | Kind::Ncm) {
            // Frames for this card, for all, and for groups. Some know no
            // filter, and give all there is.
            self.ask(&mut ep0, slot, setup(0x21, 0x43, 0xE, control, 0), None);
        }
        let mut n = Net {
            gen: next_gen(),
            slot,
            kind: f.kind,
            name: chip.map_or(f.kind.name(), Chip::name),
            layout,
            mac,
            dci_in,
            dci_out,
            ring_in,
            ring_out,
            mps_out: f.bulk_out.1,
            pages,
            rx: [(0, None); RX],
            tx: [0; TX],
            head: 0,
            carry: Carry::new(),
            adapter: started.map(|(a, at)| (a, ep0, at)),
            count: 0,
            full: None,
            dead: false,
        };
        // At boot, once all is looked at: until then events are dropped.
        if self.state.running {
            n.start(self.db);
        }
        self.net = Some(n);
        Some(())
    }

    /// RNDIS message `kind`, and the answer, if it went well.
    fn rndis(&mut self, ep0: &mut Ring, slot: u32, control: u16, kind: u32, buf: u64) -> Option<[u8; 64]> {
        let mut m = [0; 76];
        let n = rndis::ask(kind, &mut m);
        unsafe { core::ptr::copy_nonoverlapping(m.as_ptr(), buf as *mut u8, n) };
        if !self.ask(ep0, slot, setup(0x21, 0, 0, control, n as u16), Some((buf, n as u16))) {
            return None;
        }
        // It may take a moment, and say other things first.
        for _ in 0..10 {
            clear(buf, 1025);
            if self.ask(ep0, slot, setup(0xA1, 1, 0, control, 1025), Some((buf, 1025))) {
                let a = unsafe { read_volatile(buf as *const [u8; 64]) };
                if let Some(ok) = rndis::answer(kind, &a) {
                    return ok.then_some(a);
                }
            }
            if self.late() {
                break;
            }
            delay(20);
        }
        None
    }
}

/// The first controller with a network device, and that.
fn both() -> Option<(&'static mut Xhci, u32)> {
    all().find_map(|x| {
        let gen = x.net.as_ref().filter(|n| !n.dead)?.gen;
        Some((x, gen))
    })
}

/// The network device plugged in now: which one of all since boot, its
/// address and its driver.
pub fn card() -> Option<(u32, Mac, &'static str)> {
    let (x, gen) = both()?;
    x.net.as_ref().map(|n| (gen, n.mac, n.name))
}

/// Whether its cable is in, as far as it says.
pub fn link() -> bool {
    let Some((x, _)) = both() else { return false };
    let Some((mut a, mut ep0, buf)) = x.net.as_mut().and_then(|n| n.adapter.take()) else { return true };
    let slot = x.net.as_ref().map_or(0, |n| n.slot);
    x.net_from = x.total;
    let up = a.link(&mut Zero { x, ep0: &mut ep0, slot, buf });
    // It may have been unplugged meanwhile, but its slot is still its own.
    if let Some(n) = x.net.as_mut().filter(|n| n.slot == slot) {
        n.adapter = Some((a, ep0, buf));
        n.dead |= up.is_none();
    }
    up == Some(true)
}

/// Calls `f` with each frame that came.
pub fn receive(mut f: impl FnMut(&[u8])) {
    let Some((x, _)) = both() else { return };
    // Between two ticks too: a program may be waiting for an answer.
    let mut any = false;
    while let Some(t) = x.events.next() {
        any |= x.handle(t, sched::now_ms());
    }
    wr64(x.ir + 0x18, x.events.dequeue());
    if any {
        sched::wake_key();
    }
    let Some(n) = x.net.as_mut() else { return };
    let (many, _) = n.shape();
    for _ in 0..many {
        let i = n.head;
        let Some(len) = n.rx[i].1.filter(|_| !n.dead) else { return };
        let at = n.rx_buf(i);
        // SAFETY: a buffer of the device's own pages; its transfer ended.
        net::unwrap(n.kind, &mut n.carry, unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) }, &mut f);
        n.listen(x.db, i);
        n.head = (i + 1) % many;
    }
}

pub fn has_room() -> bool {
    let Some(n) = both().and_then(|(x, _)| x.net.as_mut()) else { return false };
    if n.tx.contains(&0) {
        return true;
    }
    let now = sched::now_ms();
    n.dead |= now - *n.full.get_or_insert(now) > STUCK_MS;
    false
}

/// Sends `frame`: false if there is no room for it.
pub fn send(frame: &[u8]) -> bool {
    let Some((x, _)) = both() else { return false };
    let Some(n) = x.net.as_mut() else { return false };
    let Some(i) = n.tx.iter().position(|&at| at == 0) else { return false };
    let buf = n.buf(RX + i);
    // SAFETY: as in `receive`; nothing of it is on its way.
    let Some(len) = net::wrap(n.kind, n.layout, n.count, n.mps_out, frame, unsafe { &mut *(buf as *mut [u8; BUF]) }) else {
        return false;
    };
    n.count = n.count.wrapping_add(1);
    n.tx[i] = n.ring_out.push(Trb::new(ring::TYPE_NORMAL, buf, len as u32, 1 << 5));
    wr(x.db + 4 * n.slot as u64, n.dci_out);
    true
}
