//! Wi-Fi for the rest of jinxed, whichever adapter is there: the station
//! (`jinxed::wifi::station`), the networks the user knows, and what the
//! settings, jsh and `netdev` ask. The adapters' own drivers only move bytes:
//! `xhci::wifi` those on USB, `rtw` Realtek's cards, `mtw` MediaTek's, `ath`
//! Atheros', `iwl` Intel's. One adapter at a time, in that order.

use core::fmt::Write;
use core::future::Future;
use core::pin::Pin;
use core::ptr::{addr_of_mut, NonNull};

use jinxed::crypto::wipe;
use jinxed::net::Mac;
use jinxed::settings::draw::Buf;
use jinxed::settings::wifi::{Air, NOT_NEAR, SHOWN};
use jinxed::wifi::known::{self, Known, Network};
use jinxed::wifi::station::{Near, Radio, State as Doing, Station, Why};
use jinxed::wifi::{unknown, Name, Security};
use lang::key;

use crate::serial::Echo;
use crate::usbbus::next_gen;
use crate::xhci::wifi as usb;
use crate::{ath, disk, iwl, mtw, pci, rtw, sched};

const PAGE: u64 = 4096;

/// The station of the adapter that works, on frames made for the first one.
struct Kept {
    station: Option<Station>,
    /// Its driver's name, as the network card's.
    driver: &'static str,
    /// The last name joined, and how often that or the adapter changed.
    joined: Option<Name>,
    gen: u32,
}

static mut KEPT: Option<NonNull<Kept>> = None;
static mut KNOWN: Option<Known> = None;
/// Why there is no Wi-Fi though there is an adapter, for the settings.
static mut TROUBLE: Trouble = Trouble::None;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    None,
    /// This file for it is not on the disk.
    NoProgram(&'static str),
    Broken(&'static str),
    /// A switch of the laptop keeps its radio off.
    Dark,
}

fn kept() -> Option<&'static mut Kept> {
    // SAFETY: set once, to frames of its own that are never freed; borrows
    // are short and jinxed runs one thing at a time.
    unsafe { (*addr_of_mut!(KEPT)).map(|mut k| k.as_mut()) }
}

fn make() -> Option<()> {
    let at = crate::process::frames().alloc_contiguous((size_of::<Kept>() as u64).div_ceil(PAGE))? as *mut Kept;
    // SAFETY: frames of its own, identity-mapped, kept for good.
    unsafe {
        at.write(Kept { station: None, driver: "", joined: None, gen: 0 });
        *addr_of_mut!(KEPT) = NonNull::new(at);
    }
    Some(())
}

/// Whether there is an adapter with a driver.
fn there() -> bool {
    usb::there() || rtw::there() || mtw::there() || ath::there() || iwl::there()
}

/// The adapter is gone, is broken, or starts again.
pub fn off() {
    if let Some(k) = kept().filter(|_| !iwl::busy()) {
        k.station = None;
    }
}

/// The time of the station, at every tick that `radio` works: `hear` gives it
/// the frames that came. True if the known networks changed: `step` saves
/// them when the adapter is back in its place.
pub fn work<R: Radio>(id: (u16, u16), driver: &'static str, mac: Mac, now: u64, radio: &mut R, hear: impl FnOnce(&mut Station, &mut R)) -> bool {
    let Some(k) = kept().or_else(|| make().and_then(|_| kept())) else { return false };
    let st = k.station.get_or_insert_with(|| {
        let _ = writeln!(crate::serial::Serial, "wifi: {} works, {}", Id(id), Hex(mac));
        (k.driver, k.joined, k.gen) = (driver, None, next_gen());
        Station::new(mac)
    });
    let before = (st.state(known()), st.error);
    hear(st, radio);
    let changed = st.step(known(), now, radio);
    said(st, before);
    if let Some((name, ..)) = st.with().filter(|_| st.online() && k.joined != st.with().map(|n| n.0)) {
        k.joined = Some(name);
        k.gen = next_gen();
    }
    changed
}

/// A driver's life, polled by it, in frames of its own at `at`.
pub fn put<F: Future<Output = ()> + 'static>(at: u64, f: F) -> Pin<&'static mut dyn Future<Output = ()>> {
    let at = at as *mut F;
    // SAFETY: the caller's frames, big enough, and nothing else is in them;
    // it stays there until it is dropped.
    unsafe {
        at.write(f);
        Pin::new_unchecked(&mut *at)
    }
}

/// MediaTek's files (`jinxed::wifi::unpack`), unpacked while a chip
/// takes them: both at once, as an adapter on USB must not wait for a disk
/// that is there too.
static mut FILES: [Option<(&'static str, u64, usize)>; 2] = [None; 2];
/// More than any of them; the frames are given back after the start.
const FILE_MAX: usize = 4 << 20;

/// The length of `name` unpacked, 0 if it is damaged. None: it is not there.
pub fn unpack(name: &'static str) -> Option<u32> {
    // SAFETY: jinxed runs one thing at a time, and this is only for `FILES`.
    let files = unsafe { &mut *addr_of_mut!(FILES) };
    if let Some(f) = files.iter().flatten().find(|f| f.0 == name) {
        return Some(f.2 as u32);
    }
    let mut b = [0; 4];
    let len = match disk::files().read(name, 0, &mut b) {
        Ok(n) if n >= 4 => u32::from_le_bytes(b) as usize,
        Ok(_) => return Some(0),
        Err(_) => return None,
    };
    let Some(free) = files.iter_mut().find(|f| f.is_none()).filter(|_| (1..=FILE_MAX).contains(&len)) else { return Some(0) };
    let pages = (len as u64).div_ceil(PAGE);
    let Some(at) = crate::process::frames().alloc_contiguous(pages) else { return Some(0) };
    // SAFETY: frames of its own, identity-mapped.
    let out = unsafe {
        core::ptr::write_bytes(at as *mut u8, 0, len);
        core::slice::from_raw_parts_mut(at as *mut u8, len)
    };
    if !jinxed::wifi::unpack(|from, b| disk::files().read(name, from, b).ok(), out) {
        crate::process::frames().free_contiguous(at, pages);
        return Some(0);
    }
    *free = Some((name, at, len));
    Some(len as u32)
}

/// What is from `at` on in the unpacked file `name`.
pub fn unpacked(name: &str, at: u32) -> &'static [u8] {
    // SAFETY: as in `unpack`; who asks copies it at once.
    let files = unsafe { &*addr_of_mut!(FILES) };
    let Some(f) = files.iter().flatten().find(|f| f.0 == name) else { return &[] };
    unsafe { core::slice::from_raw_parts(f.1 as *const u8, f.2) }.get(at as usize..).unwrap_or(&[])
}

/// The files are not needed any more.
pub fn packed() {
    for f in unsafe { &mut *addr_of_mut!(FILES) }.iter_mut() {
        if let Some((_, at, len)) = f.take() {
            crate::process::frames().free_contiguous(at, (len as u64).div_ceil(PAGE));
        }
    }
}

pub fn trouble(t: Trouble) {
    unsafe { *addr_of_mut!(TROUBLE) = t };
}

pub fn troubled() -> Trouble {
    unsafe { *addr_of_mut!(TROUBLE) }
}

/// The networks known, from their file the first time.
pub fn known() -> &'static mut Known {
    let k = unsafe { &mut *addr_of_mut!(KNOWN) };
    k.get_or_insert_with(|| {
        let mut text = [0u8; known::FILE_MAX];
        let n = disk::files().read(known::PATH, 0, &mut text).unwrap_or(0);
        let k = Known::parse(&text[..n.min(text.len())]);
        wipe(&mut text);
        k
    })
}

/// Writes them back. The buffer is on the stack: it holds passwords, and is
/// wiped.
fn save() {
    let mut text = Buf::<{ known::FILE_MAX }>::new();
    let _ = known().write(&mut text);
    if disk::files().write(known::PATH, text.as_str().as_bytes()).is_err() {
        let _ = writeln!(crate::serial::Serial, "wifi: the disk did not take the networks");
    }
    text.wipe();
}

/// An adapter's numbers, as lists of them have them.
pub struct Id(pub (u16, u16));

impl core::fmt::Display for Id {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{:04x}:{:04x}", self.0 .0, self.0 .1)
    }
}

/// What changed since `before`, for the log; the networks' names are not
/// kept there, for a report.
fn said(st: &Station, before: (Doing, Option<(Name, Why)>)) {
    let mut log = crate::serial::Serial;
    if let Some((name, why)) = st.error.filter(|_| st.error != before.1) {
        let _ = write!(log, "wifi: ");
        let _ = write!(Echo, "{}", name);
        let _ = match why {
            Why::Refused(n) => writeln!(log, " refused, reason {}", n),
            _ => writeln!(log, ": {}", why.text()),
        };
    }
    if let Some((name, bssid, _)) = st.with().filter(|_| st.online() && before.0 != Doing::Online) {
        let _ = write!(log, "wifi: on ");
        let _ = write!(Echo, "{}", name);
        let _ = writeln!(log, " ({}, {})", Hex(bssid), st.protection());
    }
}

struct Hex(Mac);

impl core::fmt::Display for Hex {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

/// Whether a driver has PCI card `id`: it may be off, for an adapter on USB,
/// without its program or after a fault.
pub fn knows((vendor, device): (u16, u16)) -> bool {
    use jinxed::wifi::{ath9k, iwl, mediatek, realtek};
    ath9k::is_it(vendor, device)
        || realtek::pci::card(vendor, device).is_some()
        || mediatek::pci::card(vendor, device).is_some()
        || vendor == 0x8086 && iwl::name(device).is_some()
}

/// The adapter at work: its driver's time, once a tick at least. `deliver`
/// gets the Ethernet frames that came.
pub fn step(mut deliver: impl FnMut(&[u8])) {
    if !there() || iwl::busy() {
        return;
    }
    // The disk may be on the adapter's controller, whose events for it are
    // only kept while it is in its place: read before, written after.
    known();
    // An adapter on USB goes before the card that is in the PC.
    if usb::there() || rtw::there() || mtw::there() || ath::there() {
        iwl::step(false, &mut |_| {});
    }
    let changed = if usb::there() {
        if rtw::runs() {
            rtw::stop();
        }
        if mtw::runs() {
            mtw::stop();
        }
        if ath::runs() {
            ath::stop();
        }
        usb::step(&mut deliver)
    } else if rtw::there() {
        rtw::step(&mut deliver)
    } else if mtw::there() {
        mtw::step(&mut deliver)
    } else if ath::there() {
        ath::step(&mut deliver)
    } else {
        iwl::step(true, &mut deliver)
    };
    if changed {
        save();
    }
}

/// The adapter and its station, for what the user asks.
fn with<R>(f: impl FnOnce(&mut Station, &mut dyn Radio) -> R) -> Option<R> {
    if iwl::busy() {
        return None;
    }
    let (mut f, mut r) = (Some(f), None);
    let mut ask = |radio: &mut dyn Radio| r = kept().and_then(|k| k.station.as_mut()).zip(f.take()).map(|(s, f)| f(s, radio));
    if usb::there() {
        usb::with(&mut ask);
    } else if rtw::there() {
        rtw::with(&mut ask);
    } else if mtw::there() {
        mtw::with(&mut ask);
    } else if ath::there() {
        ath::with(&mut ask);
    } else {
        iwl::with(&mut ask);
    }
    r
}

/// The card, for `netdev`: which one, and on which network, of all since
/// boot, and its address.
pub fn card() -> Option<(u32, Mac)> {
    let k = kept().filter(|_| usb::runs() || !usb::there() && (rtw::runs() || mtw::runs() || ath::runs() || iwl::runs()))?;
    Some((k.gen, k.station.as_ref()?.mac))
}

/// Its driver's name.
pub fn driver() -> &'static str {
    card().and_then(|_| kept()).map_or("", |k| k.driver)
}

pub fn online() -> bool {
    card().is_some() && kept().and_then(|k| k.station.as_ref()).is_some_and(|s| s.online())
}

pub fn has_room() -> bool {
    with(|s, air| s.has_room(air)).unwrap_or(false)
}

pub fn send(frame: &[u8]) -> bool {
    with(|s, air| s.send(frame, sched::now_ms(), air)).unwrap_or(false)
}

/// Whether it is on, and the network it is on. None without an adapter that
/// works.
pub fn brief() -> Option<(bool, Option<Name>)> {
    let on = known().on;
    with(|s, _| (on, s.with().filter(|_| s.online()).map(|w| w.0)))
}

/// What the settings and `wifi` show. Asking keeps the list fresh.
pub fn with_air<R>(f: impl FnOnce(&Air) -> R) -> R {
    const NONE: Near = Near { name: Name::EMPTY, signal: NOT_NEAR, channel: 0, security: Security::Open, known: false, used: false };
    let k = known();
    let now = sched::now_ms();
    let mut near = [NONE; SHOWN + known::MAX];
    let mut n = 0;
    let got = with(|s, _| {
        s.watch(now);
        n = if k.on { s.list(k, now, &mut near[..SHOWN]) } else { 0 };
        (s.state(k), s.with().map(|w| (w.0, w.2)), s.protection(), s.error)
    });
    let Some((state, with, protection, error)) = got else {
        let mut what = Buf::new();
        return f(&Air { lack: Some((lack(&mut what), what.as_str())), on: k.on, ..Air::NONE });
    };
    // The known ones that are not near, so that they can be forgotten.
    for net in k.iter() {
        if !near[..n].iter().any(|o| o.known && o.name == net.name) {
            let security = if net.secret.get().is_empty() { Security::Open } else { Security::Wpa2 };
            near[n] = Near { name: net.name, security, known: true, ..NONE };
            n += 1;
        }
    }
    f(&Air { lack: None, on: k.on, state, with, protection, error, near: &near[..n] })
}

/// Why no network can be joined, and what that is about.
fn lack(what: &mut Buf<64>) -> &'static str {
    if !usb::there() && !rtw::there() && !mtw::there() && !ath::there() {
        if let Some(why) = iwl::lack(what) {
            return why;
        }
    }
    if there() {
        return match unsafe { *addr_of_mut!(TROUBLE) } {
            Trouble::None => key!("the Wi-Fi adapter is starting"),
            Trouble::NoProgram(path) => {
                let _ = write!(what, " {}", path);
                key!("a file for the adapter is missing:")
            }
            Trouble::Dark => key!("a switch or key of this PC keeps Wi-Fi off"),
            Trouble::Broken(why) => {
                let _ = write!(what, " {}", why);
                key!("the Wi-Fi adapter stopped working:")
            }
        };
    }
    let card = || {
        pci::devices().find_map(|d| {
            let (class, sub, _) = d.class();
            Some((unknown::pci(class, sub, d.vendor_device().0)?, d.vendor_device()))
        })
    };
    let Some((maker, id)) = usb::stranger().or_else(card) else {
        return key!("no Wi-Fi card found");
    };
    let _ = write!(what, " {} {}", maker, Id(id));
    key!("this Wi-Fi card is not supported yet:")
}

/// Joins `net`; it is known from then on if that works. Without a password,
/// the one known is used. False if there is no adapter for it.
pub fn connect(mut net: Network) -> bool {
    if let Some(k) = known().find(&net.name).filter(|_| net.secret.get().is_empty()) {
        net = *k;
    }
    if !known().on {
        turn(true);
    }
    with(|s, air| s.connect(net, air)).is_some()
}

pub fn disconnect() {
    with(|s, air| s.disconnect(air));
}

/// Whether it was known.
pub fn forget(name: &Name) -> bool {
    let was = known().forget(name);
    if was {
        save();
    }
    with(|s, air| s.forgotten(name, air));
    was
}

/// Wi-Fi on or off.
pub fn turn(on: bool) {
    known().on = on;
    save();
}
