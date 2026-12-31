//! The network: the cards (`e1000.rs` for Intel's, `r8169.rs` for Realtek's,
//! `virtio_net.rs` in virtual machines, `nics/` for the others) and the
//! protocol stack (`jinxed::net`), on one card at a time: one with a cable. A
//! phone or an adapter on USB (`xhci::net`) takes its place while it is
//! plugged in. Wi-Fi (`air`) is used when no other has a cable.
//!
//! The timer moves frames between them every tick; the network syscalls
//! start an operation, then sleep a tick at a time until it is done. Both
//! run in jinxed with interrupts off, never in the middle of each other (the
//! timer only fires in ring 3, while jinxed is idle or where `wait` lets it),
//! as for sound.
//!
//! arcane programs hold at most 4 connections (handles 0 to 3, each with its
//! TLS client); Linux programs reach the stack through `lx::inet`, which
//! hears after each poll that something may have changed. Each TCP socket
//! slot of the stack gets its 272 KiB of rings from the frames the first
//! time it is needed, and keeps them.

use core::fmt::Write;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use jinxed::clock::DateTime;
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::net::{ntp, Addr, Config, Error, Poll, Socket, Stack};
use jinxed::nic::{choose_with_air as choose, is_wired, Link, Looks};
use jinxed::tls::{self, Client};
use jinxed::x509;

use crate::e1000::{self, E1000};
use crate::nics::alc::{self, Alc};
use crate::nics::bge::{self, Bge};
use crate::nics::jme::{self, Jme};
use crate::nics::msk::{self, Msk};
use crate::nics::nfe::{self, Nfe};
use crate::nics::vge::{self, Vge};
use crate::nics::vr::{self, Vr};
use crate::nics::{i8255x::I8255x, ne2k::Ne2k, pcnet::Pcnet, r8139::R8139, tulip::Tulip, vmxnet3::Vmxnet3};
use crate::pci;
use crate::r8169::{self, R8169};
use crate::virtio_net::VirtioNet;
use crate::air as wifi;
use crate::xhci::net as usb;
use crate::sched;

/// Connections arcane programs may hold at once: who owns each, and its
/// socket in the stack, two while it is not known which one will answer.
const SOCKETS: usize = 4;
/// How long the answer for a name's other kind of address is waited for,
/// and how long the first address may take before the second is tried too
/// (RFC 8305).
const OTHER_MS: u64 = 50;
const NEXT_MS: u64 = 250;
/// How long a program waits for a connection or a reply, at most.
const WAIT_MS: u64 = 20_000;

/// A card, by its driver.
pub enum Card {
    Intel(E1000),
    Realtek(R8169),
    Virtio(VirtioNet),
    Vmware(Vmxnet3),
    Realtek100(R8139),
    Intel100(I8255x),
    Amd(Pcnet),
    Dec(Tulip),
    Ne2k(Ne2k),
    Atheros(Alc),
    Broadcom(Bge),
    Marvell(Msk),
    Nvidia(Nfe),
    JMicron(Jme),
    Rhine(Vr),
    Velocity(Vge),
    /// On USB: which one, its address and its driver's name.
    Usb(u32, [u8; 6], &'static str),
    /// Wi-Fi: which one and on which network, and its address.
    Air(u32, [u8; 6]),
}

/// `$do` with the driver of `$card` as `$c`, or `$usb`, or `$air`.
macro_rules! driver {
    ($card:expr, $c:ident => $do:expr, $usb:expr, $air:expr) => {
        match $card {
            Card::Intel($c) => $do,
            Card::Realtek($c) => $do,
            Card::Virtio($c) => $do,
            Card::Vmware($c) => $do,
            Card::Realtek100($c) => $do,
            Card::Intel100($c) => $do,
            Card::Amd($c) => $do,
            Card::Dec($c) => $do,
            Card::Ne2k($c) => $do,
            Card::Atheros($c) => $do,
            Card::Broadcom($c) => $do,
            Card::Marvell($c) => $do,
            Card::Nvidia($c) => $do,
            Card::JMicron($c) => $do,
            Card::Rhine($c) => $do,
            Card::Velocity($c) => $do,
            Card::Usb(..) => $usb,
            Card::Air(..) => $air,
        }
    };
}

impl Card {
    /// The driver that takes `dev`, started, if jinxed has one.
    fn take(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Card> {
        let c = e1000::init(dev, frames, ram).map(Card::Intel);
        let c = c.or_else(|| R8139::init(dev, frames).map(Card::Realtek100));
        let c = c.or_else(|| r8169::init(dev, frames, ram).map(Card::Realtek));
        let c = c.or_else(|| VirtioNet::init(dev, frames).map(Card::Virtio));
        let c = c.or_else(|| Vmxnet3::init(dev, frames, ram).map(Card::Vmware));
        let c = c.or_else(|| I8255x::init(dev, frames).map(Card::Intel100));
        let c = c.or_else(|| Pcnet::init(dev, frames).map(Card::Amd));
        let c = c.or_else(|| Tulip::init(dev, frames).map(Card::Dec));
        let c = c.or_else(|| alc::init(dev, frames, ram).map(Card::Atheros));
        let c = c.or_else(|| bge::init(dev, frames, ram).map(Card::Broadcom));
        let c = c.or_else(|| msk::init(dev, frames, ram).map(Card::Marvell));
        let c = c.or_else(|| nfe::init(dev, frames, ram).map(Card::Nvidia));
        let c = c.or_else(|| jme::init(dev, frames, ram).map(Card::JMicron));
        let c = c.or_else(|| vr::init(dev, frames).map(Card::Rhine));
        let c = c.or_else(|| vge::init(dev, frames, ram).map(Card::Velocity));
        c.or_else(|| Ne2k::init(dev, frames).map(Card::Ne2k))
    }

    pub fn mac(&self) -> [u8; 6] {
        if let Card::Usb(_, mac, _) | Card::Air(_, mac) = self {
            return *mac;
        }
        driver!(self, c => c.mac(), [0; 6], [0; 6])
    }

    /// Its driver's name.
    pub fn name(&self) -> &'static str {
        match self {
            Card::Intel(c) => c.name(),
            Card::Realtek(c) => c.name(),
            Card::Atheros(c) => c.name(),
            Card::Virtio(_) => "virtio-net",
            Card::Vmware(_) => "vmxnet3",
            Card::Realtek100(_) => "rtl8139",
            Card::Intel100(_) => "i8255x",
            Card::Amd(_) => "pcnet",
            Card::Dec(_) => "tulip",
            Card::Ne2k(_) => "ne2000",
            Card::Broadcom(_) => "bcm57xx",
            Card::Marvell(_) => "yukon2",
            Card::Nvidia(_) => "nforce",
            Card::JMicron(_) => "jmc250",
            Card::Rhine(_) => "rhine",
            Card::Velocity(_) => "velocity",
            Card::Usb(_, _, name) => name,
            Card::Air(..) => wifi::driver(),
        }
    }

    /// What it says of its link; most on USB are taken to have one.
    fn link(&mut self) -> Link {
        driver!(self, c => c.link().into(), usb::link().into(), wifi::online().into())
    }

    fn receive(&mut self, f: impl FnMut(&[u8])) {
        driver!(self, c => c.receive(f), usb::receive(f), wifi::step(f))
    }

    fn has_room(&mut self) -> bool {
        driver!(self, c => c.has_room(), usb::has_room(), wifi::has_room())
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        driver!(self, c => c.send(frame), usb::send(frame), wifi::send(frame))
    }
}

/// What went through a card since it was found: frames and bytes.
#[derive(Clone, Copy, Default)]
pub struct Traffic {
    pub frames: u64,
    pub bytes: u64,
}

impl Traffic {
    fn add(&mut self, frame: &[u8]) {
        self.frames += 1;
        self.bytes += frame.len() as u64;
    }
}

/// A card, its link when last looked at, and its traffic.
pub struct Nic {
    pub card: Card,
    pub link: Link,
    pub received: Traffic,
    pub sent: Traffic,
}

impl Nic {
    fn new(mut card: Card) -> Nic {
        let link = card.link();
        Nic { card, link, received: Traffic::default(), sent: Traffic::default() }
    }

    /// Whether it may have a cable.
    pub fn up(&self) -> bool {
        self.link != Link::Down
    }

    fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let n = &mut self.received;
        self.card.receive(|b| {
            n.add(b);
            f(b)
        });
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        let done = self.card.send(frame);
        if done {
            self.sent.add(frame);
        }
        done
    }
}

/// The PC's cards, then (in place `USB`) the one on USB, and Wi-Fi (`AIR`);
/// which is in use; and when their links are looked at next.
const USB: usize = 4;
const AIR: usize = 5;
static mut NICS: [Option<Nic>; AIR + 1] = [const { None }; AIR + 1];
static mut NOW: Option<usize> = None;
static mut LOOKS: Looks = Looks::new(0);
/// The stack is there, from boot on: with no card too, as one may come.
static mut READY: bool = false;
static mut STACK: MaybeUninit<Stack> = MaybeUninit::uninit();
static mut OWNERS: [u32; SOCKETS] = [0; SOCKETS];
static mut SOCKS: [[Option<Socket>; 2]; SOCKETS] = [[None; 2]; SOCKETS];
/// Free frames kept for jinxed when a socket slot asks for its rings.
const RESERVE: u64 = 1024;
/// The log has the IPv4 address, and the IPv6 one.
static mut SAID: [bool; 2] = [false; 2];

/// The clock from the network: what clock.txt says, the client, and what
/// came of it, for the settings.
static mut CLOCK: (ntp::Choice, ntp::Client, &str) = (ntp::Choice::new(), ntp::Client::new(), lang::key!("no answer yet"));

/// TLS on top of a socket: its client, and whether the socket uses it.
static mut CLIENTS: MaybeUninit<[Client; SOCKETS]> = MaybeUninit::uninit();
static mut SECURE: [bool; SOCKETS] = [false; SOCKETS];
/// The peer ended the TCP stream under a TLS socket.
static mut ENDED: [bool; SOCKETS] = [false; SOCKETS];

/// Roots a server's chain may end at: jinxed's (Mozilla's), then the PEM
/// certificates in `EXTRA_ROOTS`, if any, read again at each `connect_tls`.
const EXTRA_ROOTS: &str = "/arcane/system/certs.pem";
const MAX_ROOTS: usize = 192;
static mut ROOTS: [&[u8]; MAX_ROOTS] = [&[]; MAX_ROOTS];
static mut BUILTIN: usize = 0;
static mut COUNT: usize = 0;
/// Handshakes going on: the table is only read again when there are none,
/// so none sees it change under it.
static mut HANDSHAKES: usize = 0;
static mut PEM: [u8; 64 * 1024] = [0; 64 * 1024];
static mut DER: [u8; 48 * 1024] = [0; 48 * 1024];

fn nics() -> &'static mut [Option<Nic>; AIR + 1] {
    unsafe { &mut *addr_of_mut!(NICS) }
}

/// The card in use.
fn card() -> Option<&'static mut Nic> {
    nics()[unsafe { *addr_of_mut!(NOW) }?].as_mut()
}

/// Each card found, and whether it is the one in use.
pub fn cards() -> impl Iterator<Item = (&'static Nic, bool)> {
    let now = unsafe { *addr_of_mut!(NOW) };
    nics().iter().enumerate().filter_map(move |(i, n)| Some((n.as_ref()?, now == Some(i))))
}

/// The stack, once a card was found.
fn stack() -> Option<&'static mut Stack> {
    // SAFETY: written by `start` before READY is set.
    unsafe { *addr_of_mut!(READY) }.then(|| unsafe { (*addr_of_mut!(STACK)).assume_init_mut() })
}

fn clock() -> &'static mut (ntp::Choice, ntp::Client, &'static str) {
    unsafe { &mut *addr_of_mut!(CLOCK) }
}

/// Whether the clock is set from the network, and what came of it.
pub fn clock_state() -> (bool, &'static str) {
    let (c, _, said) = clock();
    (c.on, if !c.on { "" } else if present() { said } else { lang::key!("no network card") })
}

/// Turns the clock from the network on or off, and keeps that in clock.txt.
/// False if the disk did not take it.
pub fn set_clock(on: bool) -> bool {
    let (c, client, said) = clock();
    c.on = on;
    *said = lang::key!("no answer yet");
    if let Some(st) = stack() {
        client.restart(st);
    }
    if !on {
        crate::rtc::set_shift(0);
    }
    let mut text = jinxed::settings::draw::Buf::<{ ntp::FILE_MAX }>::new();
    let _ = c.write(&mut text);
    crate::disk::files().write(ntp::PATH, text.as_str().as_bytes()).is_ok()
}

/// The time the network gave: the clocks follow it, if it is believed.
fn clock_answer(time: i64) {
    let (c, _, said) = clock();
    let mut log = crate::serial::Serial;
    let d = DateTime::from_unix(time);
    let (date, hour) = (d.date(), d.time());
    let text = |b| core::str::from_utf8(b).unwrap_or("?");
    let _ = write!(log, "clock: {} says {} {} UTC, ", c.server(), text(&date), text(&hour));
    let _ = match ntp::shift(time, crate::rtc::cmos().unix()) {
        Some(s) => {
            let before = crate::rtc::utc().unix();
            crate::rtc::set_shift(s);
            *said = lang::key!("set from the network");
            let wrote = writeln!(log, "{} s from this PC's clock: set", s);
            // Not for the seconds every PC's clock loses.
            if (time - before).abs() >= 60 {
                let d = crate::rtc::now();
                let mut now = jinxed::settings::draw::Buf::<64>::new();
                let _ = lang::say!(now, "{} {}, from {}", text(&lang::date(d.date())), text(&d.time()), c.server());
                crate::ui::notes::own(lang::key!("the clock was set"), now.as_str(), "");
            }
            wrote
        }
        None => {
            *said = lang::key!("the answer was too far back: not used");
            writeln!(log, "too far back: not used")
        }
    };
}

fn owners() -> &'static mut [u32; SOCKETS] {
    unsafe { &mut *addr_of_mut!(OWNERS) }
}

fn socks(i: usize) -> &'static mut [Option<Socket>; 2] {
    unsafe { &mut (*addr_of_mut!(SOCKS))[i] }
}

/// The stack's socket behind handle `i` (one it does not have, if none).
fn sock_of(i: usize) -> Socket {
    socks(i)[0].unwrap_or(Socket(u8::MAX))
}

fn secure() -> &'static mut [bool; SOCKETS] {
    unsafe { &mut *addr_of_mut!(SECURE) }
}

fn ended_stream() -> &'static mut [bool; SOCKETS] {
    unsafe { &mut *addr_of_mut!(ENDED) }
}

/// The TLS client of socket `i` (< SOCKETS). Borrows are short, as for the
/// stack: jinxed never switches tasks in the middle of one.
fn client(i: usize) -> &'static mut Client {
    // SAFETY: i < SOCKETS; `connect_tls` initialises a client before
    // SECURE[i] says it is used, and only then is it reached.
    unsafe { &mut *(addr_of_mut!(CLIENTS) as *mut Client).add(i) }
}

/// Starts the network cards jinxed knows, with the stack on one of them (one
/// with a link if there is): its driver's name and MAC address.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<(&'static str, [u8; 6])> {
    // With no card too: the settings show it, and write it again.
    let mut text = [0u8; ntp::FILE_MAX];
    if let Ok(n) = crate::disk::files().read(ntp::PATH, 0, &mut text) {
        clock().0 = ntp::Choice::parse(&text[..n.min(text.len())]);
    }
    start_cards(frames, ram);
    let said = card().map(|c| (c.card.name(), c.card.mac()));
    let mut seed = [0u8; 32];
    crate::rng::bytes(&mut seed);
    unsafe {
        Stack::init_in_place((*addr_of_mut!(STACK)).as_mut_ptr(), said.map_or([0; 6], |c| c.1), seed);
        *addr_of_mut!(READY) = true;
    }
    said
}

/// Starts the PC's cards, and chooses the one used.
fn start_cards(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    let kept = frames.keep(true);
    let found = pci::devices().filter(|d| is_wired(d.class().0, d.vendor_device().0, d.vendor_device().1)).filter_map(|d| Card::take(d, frames, ram));
    for (place, c) in nics()[..USB].iter_mut().zip(found) {
        *place = Some(Nic::new(c));
    }
    // Those that know their card for good keep its frames too, and take none
    // after a sleep: in the drivers' list, they would go to another.
    frames.keep(false);
    crate::rtw::init(frames, ram);
    crate::iwl::init(frames, ram);
    crate::mtw::init(frames, ram);
    crate::ath::init(frames, ram);
    frames.keep(kept);
    let now = choose(&links(), None);
    unsafe {
        *addr_of_mut!(NOW) = now;
        *addr_of_mut!(LOOKS) = Looks::new(sched::now_ms());
    }
}

/// After a sleep: the cards are started again, and the network looks where it
/// is, as with a new cable. Connections go on, if the other end kept them.
pub fn woken(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    let old = core::mem::replace(nics(), [const { None }; AIR + 1]);
    let used = unsafe { *addr_of_mut!(NOW) }.and_then(|i| Some(old[i].as_ref()?.card.mac()));
    start_cards(frames, ram);
    for (n, o) in nics().iter_mut().flatten().zip(old.iter().flatten()).filter(|(n, o)| n.card.mac() == o.card.mac()) {
        (n.received, n.sent) = (o.received, o.sent);
    }
    let Some(st) = stack() else { return };
    let mac = card().map(|c| c.card.mac());
    if mac == used && mac.is_some() {
        st.new_link(sched::now_ms());
    } else {
        st.new_card(mac.unwrap_or([0; 6]));
    }
    clock().1.restart(st);
    unsafe { *addr_of_mut!(SAID) = [false; 2] };
}

fn links() -> [Option<Link>; AIR + 1] {
    core::array::from_fn(|i| nics()[i].as_ref().map(|n| n.link))
}

/// Looks at what is plugged into USB, and twice a second at the cables:
/// the network goes through the card that has one (`nic::choose`), and
/// starts again when it comes back.
fn look(now: u64) {
    let which = |i: usize| nics()[i].as_ref().and_then(|n| if let Card::Usb(k, ..) | Card::Air(k, _) = n.card { Some(k) } else { None });
    let (there, air) = (usb::card(), wifi::card());
    let moved = which(USB) != there.map(|c| c.0);
    let roamed = which(AIR) != air.map(|c| c.0);
    let due = unsafe { (*addr_of_mut!(LOOKS)).due(now) };
    if !moved && !roamed && !due {
        return;
    }
    if moved {
        nics()[USB] = there.map(|(k, mac, name)| Nic::new(Card::Usb(k, mac, name)));
    }
    if roamed {
        nics()[AIR] = air.map(|(k, mac)| Nic::new(Card::Air(k, mac)));
    }
    let was_up = card().is_some_and(|c| c.up());
    for n in nics().iter_mut().flatten().filter(|n| due || matches!(n.card, Card::Usb(..) | Card::Air(..))) {
        n.link = n.card.link();
    }
    // From the end of this one: a slow adapter must not take all the time.
    if due {
        unsafe { *addr_of_mut!(LOOKS) = Looks::new(sched::now_ms()) };
    }
    let in_use = unsafe { &mut *addr_of_mut!(NOW) };
    let next = choose(&links(), *in_use);
    let other = next != *in_use || moved && next == Some(USB) || roamed && next == Some(AIR);
    *in_use = next;
    let c = card();
    let up = c.as_ref().is_some_and(|c| c.up());
    if !other && up == was_up {
        return;
    }
    let mut log = crate::serial::Serial;
    let name = c.as_ref().map_or("none", |c| c.card.name());
    let _ = match (other, up || c.is_none()) {
        (true, _) => writeln!(log, "network: now {}", name),
        (false, true) => writeln!(log, "network: {}, cable in", name),
        (false, false) => writeln!(log, "network: {}, no cable", name),
    };
    let Some(st) = stack() else { return };
    if other {
        let mac = c.map_or([0; 6], |c| {
            // What came while it was not in use is old.
            c.card.receive(|_| {});
            c.card.mac()
        });
        st.new_card(mac);
    } else {
        st.new_link(sched::now_ms());
    }
    clock().1.restart(st);
    unsafe { *addr_of_mut!(SAID) = [false; 2] };
}

pub fn present() -> bool {
    card().is_some()
}

/// The card's driver, "" for none.
pub fn driver() -> &'static str {
    card().map_or("", |c| c.card.name())
}

pub fn config() -> Option<Config> {
    stack()?.config()
}

/// The stack, for the Linux socket layer (`lx::inet`), and the time.
pub fn stack_now() -> Option<(&'static mut Stack, u64)> {
    Some((stack()?, sched::now_ms()))
}

/// Gives the stack the rings of a socket slot, if there is memory.
fn give(st: &mut Stack) {
    let pages = (jinxed::net::TCP_BUF as u64).div_ceil(4096);
    let f = crate::process::frames();
    if f.free_count() >= RESERVE + pages {
        if let Some(at) = f.alloc_contiguous(pages) {
            // SAFETY: frames of its own, identity-mapped, kept for good.
            st.give_buffer(unsafe { &mut *(at as *mut jinxed::net::Buffer) });
        }
    }
}

/// Opens a TCP connection, giving the stack the rings of a socket slot
/// first if it needs them.
fn open(st: &mut Stack, ip: Addr, port: u16) -> Result<Socket, Error> {
    if st.needs_buffer() {
        give(st);
    }
    st.connect(ip, port, sched::now_ms())
}

pub fn tcp_connect(ip: Addr, port: u16) -> Result<Socket, Error> {
    open(stack().ok_or(Error::NoNetwork)?, ip, port)
}

/// Bytes and frames the card in use received, and sent.
pub fn traffic() -> [u64; 4] {
    card().map_or([0; 4], |c| [c.received.bytes, c.received.frames, c.sent.bytes, c.sent.frames])
}

/// The address of the card in use, if there is one.
pub fn mac() -> Option<[u8; 6]> {
    card().map(|c| c.card.mac())
}

/// The most frames one timer tick sends.
const FRAMES_PER_TICK: usize = 64;

/// Every timer tick, and while a syscall waits: frames in, frames out.
pub fn poll() {
    let now = sched::now_ms();
    look(now);
    let Some(stack) = stack() else { return };
    let mut card = card();
    let mut arrived = |f: &[u8]| {
        let head = f.get(..8).map_or(0, |h| u64::from_le_bytes([h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]]));
        crate::rng::stir(head ^ f.len() as u64, true);
        stack.receive(f, now)
    };
    if let Some(card) = card.as_mut() {
        card.receive(&mut arrived);
    }
    // Wi-Fi goes on when another card is in use too.
    if unsafe { *addr_of_mut!(NOW) } != Some(AIR) {
        wifi::step(|_| {});
    }
    // Datagrams: the time, or for Linux programs' ports.
    let (choice, client, _) = clock();
    client.step(choice, stack, now);
    let mut dgram = [0u8; jinxed::net::UDP_MAX];
    while let Some(r) = stack.udp_take(&mut dgram) {
        let data = &dgram[..r.len.min(dgram.len())];
        match client.answer(choice, stack, &r, data, now) {
            (_, Some(time)) => clock_answer(time),
            (true, None) => {}
            (false, None) => crate::lx::inet::datagram((r.dst, r.lport), (r.src, r.sport), data, r.asked),
        }
    }
    // Whatever the card takes: what waits too long must end.
    stack.tick(now);
    if stack.listener_needs_buffer() {
        give(stack);
    }
    let mut out = [0u8; 1514];
    // This runs with interrupts off: whatever the stack wants, a bounded
    // number of frames per tick; the rest goes at the next one.
    for _ in 0..FRAMES_PER_TICK {
        // A frame the stack made and the card did not take is lost.
        if card.as_mut().is_some_and(|c| !c.up() || !c.card.has_room()) {
            stack.deliver_own(now, &mut out);
            break;
        }
        // With no card it goes nowhere.
        let Some(n) = stack.transmit(now, &mut out) else { break };
        if card.as_mut().is_some_and(|c| !c.send(&out[..n])) {
            break;
        }
    }
    crate::lx::inet::changed();
    let said = unsafe { &mut *addr_of_mut!(SAID) };
    let mut log = crate::serial::Serial;
    if let (false, Some(c)) = (said[0], stack.config()) {
        said[0] = true;
        let _ = writeln!(log, "network: {}, gateway {}, dns {}", IpText(c.ip), IpText(c.gateway), IpText(c.dns));
    }
    if let (false, Some(router)) = (said[1], stack.router6(now).filter(|_| stack.online6(now))) {
        said[1] = true;
        for a in stack.addrs6().filter(|a| !a.link_local()) {
            let _ = writeln!(log, "network: {}, router {}", a, router);
        }
    }
}

/// An address as 10.0.2.15.
pub struct IpText(pub jinxed::net::Ip);

impl core::fmt::Display for IpText {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        Addr::v4(self.0).fmt(f)
    }
}

/// How long `wait` looks for frames all the time: a tick at least.
const EAGER_MS: u64 = 20;

/// Runs `step` until it is ready or `ms` passed: again and again at
/// first (an answer from near takes less than a tick), then every tick.
fn wait<T>(ms: u64, mut step: impl FnMut(&mut Stack, u64) -> Poll<T>, timeout: T) -> T {
    let start = sched::now_ms();
    let until = start + ms;
    loop {
        poll();
        let Some(stack) = stack() else { return timeout };
        if let Poll::Ready(v) = step(stack, sched::now_ms()) {
            return v;
        }
        if sched::now_ms() >= until {
            return timeout;
        }
        if sched::now_ms() < start + EAGER_MS {
            // The clock's tick must come in, or this never ends: it does here.
            sched::yield_now();
        } else {
            sched::sleep(10);
        }
    }
}

/// A host as a program gives it: an IPv6 address may be in brackets, as in
/// a URL.
fn bare(host: &str) -> &str {
    host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host)
}

/// The addresses of `host`, the one to try first in front: written out, or
/// looked up, once there is a way out.
fn addresses(host: &str) -> Result<[Option<Addr>; 2], Error> {
    if let Some(ip) = Addr::parse(bare(host)) {
        reachable(ip)?;
        return Ok([Some(ip), None]);
    }
    if host.is_empty() || host.len() > 253 {
        return Err(Error::BadArgument);
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Ok([Some(Addr::LOCAL), Some(Addr::LOCAL4)]);
    }
    configured()?;
    let st = stack().ok_or(Error::NoNetwork)?;
    let now = sched::now_ms();
    // One of them, or both; `lookup` asks for IPv6 when that is all there is.
    let first = st.lookup(host, now)?;
    let mut six = if st.config().is_some() && st.online6(now) { st.lookup6(host, now).ok() } else { None };
    let (mut one, mut two) = (None, None);
    let mut since = 0;
    wait(
        WAIT_MS,
        |s, now| {
            if one.is_none() {
                if let Poll::Ready(r) = s.lookup_poll(first, now) {
                    (one, since) = (Some(r), now);
                }
            }
            if let Some(Poll::Ready(r)) = six.map(|slot| s.lookup_poll(slot, now)) {
                (six, two) = (None, r.ok());
            }
            // IPv4's is waited for to its end: IPv6 may not work.
            match one {
                Some(r) if six.is_none() || r.is_ok() && now >= since + OTHER_MS => {
                    if let Some(slot) = six {
                        s.lookup_drop(slot);
                    }
                    Poll::Ready(match (two, r) {
                        (Some(two), Ok(one)) if s.first6(two, now) => Ok([Some(two), Some(one)]),
                        (Some(two), Err(_)) => Ok([Some(two), None]),
                        (two, r) => r.map(|one| [Some(one), two]),
                    })
                }
                _ => Poll::Pending,
            }
        },
        Err(Error::TimedOut),
    )
}

/// Waits for a way out (a program started right after boot).
fn configured() -> Result<(), Error> {
    if !present() {
        return Err(Error::NoNetwork);
    }
    wait(5000, |s, now| if s.ready(now) { Poll::Ready(()) } else { Poll::Pending }, ());
    if stack().is_some_and(|s| s.online(sched::now_ms())) { Ok(()) } else { Err(Error::NoNetwork) }
}

/// The same for a way to `ip`; IPv6 is only waited for while it starts.
fn reachable(ip: Addr) -> Result<(), Error> {
    let step = |s: &mut Stack, now| match s.from(ip, now) {
        Some(_) => Poll::Ready(Ok(())),
        None if !present() || !ip.is_v4() && !s.starting6() => Poll::Ready(Err(Error::NoNetwork)),
        None => Poll::Pending,
    };
    wait(5000, step, Err(Error::NoNetwork))
}

/// Connects handle `i` to the first of `to` that answers: the second is
/// tried when the first failed, or did not answer for `NEXT_MS`.
fn race(i: usize, to: [Option<Addr>; 2], port: u16) -> Result<(), Error> {
    let (mut next, mut at) = (0, 0);
    let mut err = Error::NoNetwork;
    let r = wait(
        WAIT_MS,
        |st, now| {
            for k in 0..next {
                let Some(s) = socks(i)[k] else { continue };
                match st.connected(s, now) {
                    Poll::Pending => {}
                    Poll::Ready(Ok(())) => {
                        socks(i).swap(0, k);
                        return Poll::Ready(Ok(()));
                    }
                    Poll::Ready(Err(e)) => {
                        st.abort(s);
                        (socks(i)[k], err, at) = (None, e, now);
                    }
                }
            }
            if next < 2 && now >= at {
                match to[next].map(|ip| open(st, ip, port)) {
                    Some(Ok(s)) => (socks(i)[next], at) = (Some(s), now + NEXT_MS),
                    Some(Err(e)) => err = e,
                    None => {}
                }
                next += 1;
            }
            if next == 2 && *socks(i) == [None; 2] { Poll::Ready(Err(err)) } else { Poll::Pending }
        },
        Err(Error::TimedOut),
    );
    for s in socks(i).iter_mut().skip(r.is_ok() as usize) {
        if let (Some(s), Some(st)) = (s.take(), stack()) {
            st.abort(s);
        }
    }
    r
}

/// Handle `sock` of task `task`, if it holds it.
fn owned(task: u32, sock: u64) -> Option<usize> {
    let i = usize::try_from(sock).ok().filter(|&i| i < SOCKETS)?;
    (owners()[i] == task && task != 0).then_some(i)
}

/// `connect(host, port)`: a handle, or an error.
pub fn connect(task: u32, host: &str, port: u64) -> Result<u64, Error> {
    let port = u16::try_from(port).ok().filter(|&p| p != 0).ok_or(Error::BadArgument)?;
    // One task may not take every socket from the others.
    if owners().iter().filter(|&&o| o == task).count() >= SOCKETS - 1 {
        return Err(Error::Busy);
    }
    let to = addresses(host)?;
    let i = owners().iter().position(|&o| o == 0).ok_or(Error::Busy)?;
    owners()[i] = task;
    *socks(i) = [None; 2];
    secure()[i] = false;
    if let Err(e) = race(i, to, port) {
        owners()[i] = 0;
        return Err(e);
    }
    Ok(i as u64)
}

/// `connect_tls(host, port)`: a socket that speaks TLS 1.3, once the
/// server's certificate checked out for `host`.
pub fn connect_tls(task: u32, host: &str, port: u64) -> Result<u64, Error> {
    // The keys must not be guessable: with no working RDRAND, wait for the
    // pool to have seen enough of the outside world.
    if !crate::rng::strong() {
        let mut log = crate::serial::Serial;
        let _ = writeln!(log, "tls: random numbers too weak yet (no RDRAND); type or move the mouse");
        return Err(Error::SecureFailed);
    }
    let sock = connect(task, host, port)?;
    let i = sock as usize;
    let mut random = [0u8; 64];
    crate::rng::bytes(&mut random);
    // SAFETY: i < SOCKETS (a handle).
    unsafe { Client::init_in_place((addr_of_mut!(CLIENTS) as *mut Client).add(i)) };
    client(i).start(bare(host), &random, crate::rtc::utc().unix());
    random.fill(0);
    secure()[i] = true;
    ended_stream()[i] = false;
    let roots = roots();
    // SAFETY: syscalls never run in the middle of each other.
    unsafe { *addr_of_mut!(HANDSHAKES) += 1 };
    let r = wait(
        WAIT_MS,
        |st, now| {
            if let Err(e) = pump(st, i, roots, now) {
                return Poll::Ready(Err(e));
            }
            match client(i).state() {
                tls::State::Open => Poll::Ready(Ok(())),
                tls::State::Failed(e) => Poll::Ready(Err(tls_error(e))),
                tls::State::Closed => Poll::Ready(Err(Error::SecureFailed)),
                tls::State::Handshake if ended_stream()[i] => Poll::Ready(Err(Error::SecureFailed)),
                tls::State::Handshake => Poll::Pending,
            }
        },
        Err(Error::TimedOut),
    );
    unsafe { *addr_of_mut!(HANDSHAKES) -= 1 };
    if let Err(e) = r {
        let s = sock_of(i);
        if let Some(st) = stack() {
            // The alert the client queued, then a reset.
            let _ = pump(st, i, &[], sched::now_ms());
            st.abort(s);
        }
        owners()[i] = 0;
        forget(i);
        return Err(e);
    }
    Ok(sock)
}

fn tls_error(e: tls::Error) -> Error {
    match e {
        tls::Error::Untrusted => Error::Untrusted,
        tls::Error::Expired => Error::Expired,
        tls::Error::WrongHost => Error::WrongHost,
        tls::Error::Failed => Error::SecureFailed,
    }
}

/// Moves bytes between socket `i` and its TLS client: what the client has
/// to send into TCP, what TCP received into the client (no more than it
/// has room for, so nothing is lost), then the client's answers out.
fn pump(st: &mut Stack, i: usize, roots: &[&[u8]], now: u64) -> Result<(), Error> {
    let s = sock_of(i);
    flush(st, i, now)?;
    let mut buf = [0u8; 2048];
    loop {
        let room = client(i).room().min(buf.len());
        if room == 0 || ended_stream()[i] {
            break;
        }
        match st.recv(s, &mut buf[..room], now) {
            Poll::Ready(Ok(0)) => ended_stream()[i] = true,
            Poll::Ready(Ok(n)) => {
                client(i).input(&buf[..n], roots);
            }
            Poll::Ready(Err(e)) => return Err(e),
            Poll::Pending => break,
        }
    }
    flush(st, i, now)
}

/// Hands the client's output to TCP, as much as its send buffer takes.
fn flush(st: &mut Stack, i: usize, now: u64) -> Result<(), Error> {
    let c = client(i);
    while !c.output().is_empty() {
        let n = st.send(sock_of(i), c.output(), now)?;
        if n == 0 {
            break;
        }
        c.sent(n);
    }
    Ok(())
}

/// Socket `i` stops using TLS; its client's keys and data are wiped.
fn forget(i: usize) {
    if secure()[i] {
        // SAFETY: i < SOCKETS.
        unsafe { Client::init_in_place((addr_of_mut!(CLIENTS) as *mut Client).add(i)) };
    }
    secure()[i] = false;
}

/// The roots table, with the user's extra roots read again when no
/// handshake is going on.
fn roots() -> &'static [&'static [u8]] {
    // SAFETY: only used from syscalls, which never run in the middle of
    // each other; a table handed out earlier is only read during this
    // task's own `pump` calls, and holds the same certificates unless the
    // file changed in between.
    unsafe {
        let table = &mut *addr_of_mut!(ROOTS);
        let builtin = &mut *addr_of_mut!(BUILTIN);
        if *builtin == 0 {
            let mut n = 0;
            x509::each_cert(tls::ROOTS, |c| {
                if n < MAX_ROOTS {
                    table[n] = c;
                    n += 1;
                }
            });
            *builtin = n;
        }
        let count = &mut *addr_of_mut!(COUNT);
        if *addr_of_mut!(HANDSHAKES) > 0 {
            return &table[..*count];
        }
        let mut n = *builtin;
        let pem = &mut *addr_of_mut!(PEM);
        let len = crate::disk::files().read(EXTRA_ROOTS, 0, pem).unwrap_or(0).min(pem.len());
        let mut rest: &'static mut [u8] = &mut *addr_of_mut!(DER);
        let mut at = 0;
        while n < MAX_ROOTS && at < len {
            let Some((used, der_len)) = x509::pem::next(&pem[at..len], rest) else { break };
            let (cert, tail) = core::mem::take(&mut rest).split_at_mut(der_len);
            table[n] = cert;
            n += 1;
            rest = tail;
            at += used.max(1);
        }
        *count = n;
        &table[..n]
    }
}

/// `send(sock, data)`: waits until all of `data` is queued.
pub fn send(task: u32, sock: u64, data: &[u8]) -> Result<u64, Error> {
    let i = owned(task, sock).ok_or(Error::BadArgument)?;
    if secure()[i] {
        return send_tls(i, data);
    }
    let s = sock_of(i);
    let mut done = 0;
    let r = wait(
        WAIT_MS,
        |st, now| match st.send(s, &data[done..], now) {
            Ok(n) => {
                done += n;
                if done == data.len() { Poll::Ready(Ok(())) } else { Poll::Pending }
            }
            Err(e) => Poll::Ready(Err(e)),
        },
        Err(Error::TimedOut),
    );
    poll();
    r.map(|()| done as u64)
}

/// `send` on a TLS socket: waits until all of `data` is encrypted and in
/// TCP's hands.
fn send_tls(i: usize, data: &[u8]) -> Result<u64, Error> {
    let mut done = 0;
    let r = wait(
        WAIT_MS,
        |st, now| {
            match client(i).write(&data[done..]) {
                Ok(n) => done += n,
                Err(_) => return Poll::Ready(Err(Error::SecureFailed)),
            }
            if let Err(e) = pump(st, i, &[], now) {
                return Poll::Ready(Err(e));
            }
            match done == data.len() && client(i).output().is_empty() {
                true => Poll::Ready(Ok(())),
                false => Poll::Pending,
            }
        },
        Err(Error::TimedOut),
    );
    poll();
    r.map(|()| done as u64)
}

/// `receive` on a TLS socket: plaintext, 0 at the end (close_notify); the
/// TCP stream ending without close_notify is Closed, so that a program can
/// tell a page cut by someone in the middle from a whole one.
fn receive_tls(i: usize, buf: &mut [u8]) -> Result<u64, Error> {
    let r = wait(
        WAIT_MS,
        |st, now| {
            let fault = pump(st, i, &[], now).err();
            let c = client(i);
            match c.read(buf) {
                Ok(n) if n > 0 => return Poll::Ready(Ok(n)),
                Ok(_) => {}
                Err(_) => return Poll::Ready(Err(Error::SecureFailed)),
            }
            match c.state() {
                tls::State::Closed => Poll::Ready(Ok(0)),
                tls::State::Failed(_) => Poll::Ready(Err(Error::SecureFailed)),
                _ if fault.is_some() => Poll::Ready(Err(fault.unwrap_or(Error::Closed))),
                _ if ended_stream()[i] => Poll::Ready(Err(Error::Closed)),
                _ => Poll::Pending,
            }
        },
        Err(Error::TimedOut),
    );
    poll();
    r.map(|n| n as u64)
}

/// `receive(sock, buf)`: bytes received, 0 at the end.
pub fn receive(task: u32, sock: u64, buf: &mut [u8]) -> Result<u64, Error> {
    let i = owned(task, sock).ok_or(Error::BadArgument)?;
    if secure()[i] {
        return receive_tls(i, buf);
    }
    let s = sock_of(i);
    let r = wait(WAIT_MS, |st, now| st.recv(s, buf, now), Err(Error::TimedOut));
    poll();
    r.map(|n| n as u64)
}

/// `close(sock)`.
pub fn close(task: u32, sock: u64) {
    if let (Some(i), Some(stack)) = (owned(task, sock), stack()) {
        if secure()[i] {
            client(i).close();
            let _ = flush(stack, i, sched::now_ms());
            forget(i);
        }
        stack.close(sock_of(i), sched::now_ms());
        owners()[i] = 0;
        poll();
    }
}

/// `ping(host)`: the round trip in ms.
pub fn ping(host: &str) -> Result<u64, Error> {
    let ip = addresses(host)?[0].ok_or(Error::NotFound)?;
    let slot = stack().ok_or(Error::NoNetwork)?.ping(ip, sched::now_ms())?;
    wait(WAIT_MS, |s, now| s.ping_poll(slot, now), Err(Error::TimedOut))
}

/// `net_status()`: 1 with an address, 0 still waiting, -1 no card.
pub fn status() -> i64 {
    match stack() {
        _ if !present() => -1,
        Some(st) if st.online(sched::now_ms()) => 1,
        _ => 0,
    }
}

/// A task ended: its connections are reset.
pub fn ended(task: u32) {
    let Some(stack) = stack() else { return };
    for (i, o) in owners().iter_mut().enumerate() {
        if *o == task {
            for s in socks(i).iter_mut().filter_map(Option::take) {
                stack.abort(s);
            }
            *o = 0;
            forget(i);
        }
    }
}
