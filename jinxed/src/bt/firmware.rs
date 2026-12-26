//! The firmware of Bluetooth adapters on USB, those inside laptops too: most
//! do little or nothing before the PC gives it to them. `run` finds out what
//! the adapter is, and hands it its files; then `host` starts it as any
//! other. The files are linux-firmware's (tools/make-bluetooth.sh), and none
//! is a part of jinxed: they run in the adapter.
//!
//! It is written as one thing after the other: a future, that jsh's task goes
//! on with whenever the adapter moved. `Port` is between it and the driver,
//! which moves the bytes. What the adapter says and what is in the files is
//! hostile: every length is checked, and every wait ends.
//!
//! - `intel`: 7260 to 9560, AX200 to AX211
//! - `realtek`: RTL8723 to RTL8852
//! - `mediatek`: MT7921, MT7922
//! - `atheros`: AR3012, QCA6174 and later
//! - `broadcom`: a .hcd file, if somebody put one there

use core::cell::{Cell, RefCell};
use core::fmt::Arguments;
use core::future::poll_fn;
use core::task::Poll;

use super::{hci, le16, Packet};

mod atheros;
mod broadcom;
mod intel;
mod mediatek;
mod realtek;

/// Where the files are.
pub const FOLDER: &str = "/arcane/system/firmware/bluetooth/";
/// The most that goes to the adapter at once, or is read of a file.
pub const OUT: usize = 1024;
/// Events not looked at yet.
const EVENTS: usize = 8;
const EVENT: usize = 257;
/// How long (ms) an answer may take.
const ANSWER_MS: u64 = 2_000;
/// The same, when it is not known that there is somebody to answer.
const PROBE_MS: u64 = 1_000;

/// The adapter: its maker's and its own USB numbers, and its version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Id {
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

impl Id {
    /// From the device's descriptor.
    pub fn of(d: &[u8; 18]) -> Id {
        let [vendor, product, version] = [8, 10, 12].map(|at| u16::from_le_bytes([d[at], d[at + 1]]));
        Id { vendor, product, version }
    }
}

pub type FileName = Packet<48>;

/// Why an adapter did not start.
#[derive(Clone, Copy)]
pub enum Fault {
    /// This file is not on the disk.
    Missing(FileName),
    /// The file is not what it should be.
    Damaged(FileName),
    /// The adapter said no.
    Refused,
    Silent,
    /// One of a known maker's that jinxed does not know.
    Unknown,
}

/// What is outside: the disk, and the log.
pub trait Outside {
    /// The bytes of file `path` from `at` on: how many came. None: no file.
    fn read(&self, path: &str, at: u32, into: &mut [u8]) -> Option<usize>;
    fn log(&self, line: Arguments);
}

/// Where a request to the adapter is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Free,
    /// For the driver to take: over endpoint 0, with these 8 bytes, or as
    /// data.
    Control(u64),
    Data,
    /// The driver has it.
    Gone,
    Done(bool),
}

/// Between `run` and the driver.
pub struct Port {
    outside: &'static dyn Outside,
    now: Cell<u64>,
    way: Cell<Way>,
    out: RefCell<([u8; OUT], usize)>,
    events: RefCell<([[u8; EVENT]; EVENTS], usize, usize)>,
    /// The last event of the maker's own: its number, and the byte after.
    /// It may overtake an answer, which comes another way.
    own: Cell<Option<(u8, u8)>>,
}

/// An event, or an answer.
type Said = Packet<EVENT>;

/// The least the driver takes (us) before the loader goes on.
pub const REST_US: u64 = 50;

/// Lets the driver go on, once.
async fn rest() {
    let mut done = false;
    poll_fn(|_| if core::mem::replace(&mut done, true) { Poll::Ready(()) } else { Poll::Pending }).await
}

impl Port {
    pub const fn new(outside: &'static dyn Outside) -> Port {
        Port { outside, now: Cell::new(0), way: Cell::new(Way::Free), out: RefCell::new(([0; OUT], 0)), events: RefCell::new(([[0; EVENT]; EVENTS], 0, 0)), own: Cell::new(None) }
    }

    // What the driver calls.

    pub fn set_now(&self, now: u64) {
        self.now.set(now);
    }

    /// A request for endpoint 0: its first 8 bytes. What goes with them is
    /// put in `into`.
    pub fn next_control(&self, into: &mut [u8]) -> Option<u64> {
        let Way::Control(setup) = self.way.get() else { return None };
        self.take(into);
        Some(setup)
    }

    /// Data for the bulk endpoint: how long.
    pub fn next_data(&self, into: &mut [u8]) -> Option<usize> {
        (self.way.get() == Way::Data).then(|| {
            let n = self.take(into);
            // Nobody hears that it arrived: what comes next waits in turn.
            self.way.set(Way::Done(true));
            n
        })
    }

    fn take(&self, into: &mut [u8]) -> usize {
        let out = self.out.borrow();
        let n = out.1.min(into.len());
        into[..n].copy_from_slice(&out.0[..n]);
        self.way.set(Way::Gone);
        n
    }

    /// The request over endpoint 0 ended: with what came, if it asked for
    /// something; None if it was refused.
    pub fn ended(&self, got: Option<&[u8]>) {
        if self.way.get() != Way::Gone {
            return;
        }
        if let Some(b) = got {
            let mut out = self.out.borrow_mut();
            let n = b.len().min(OUT);
            out.0[..n].copy_from_slice(&b[..n]);
            out.1 = n;
        }
        self.way.set(Way::Done(got.is_some()));
    }

    /// An event came, whole. More than there is room for are lost.
    pub fn event(&self, b: &[u8]) {
        if let [0xFF, _, what, rest @ ..] = b {
            self.own.set(Some((*what, rest.first().copied().unwrap_or(0))));
        }
        let mut e = self.events.borrow_mut();
        let (first, count) = (e.1, e.2);
        if count < EVENTS && b.len() <= EVENT {
            e.0[(first + count) % EVENTS][..b.len()].copy_from_slice(b);
            e.2 += 1;
        }
    }

    // What the loaders call.

    fn log(&self, line: Arguments) {
        self.outside.log(line);
    }

    async fn sleep(&self, ms: u64) {
        let end = self.now.get() + ms;
        while self.now.get() <= end {
            rest().await;
        }
    }

    /// `f`'s value, once it has one, for `ms`.
    async fn until<R>(&self, ms: u64, mut f: impl FnMut() -> Option<R>) -> Option<R> {
        let end = self.now.get() + ms;
        loop {
            if let Some(r) = f() {
                return Some(r);
            }
            if self.now.get() > end {
                return None;
            }
            rest().await;
        }
    }

    async fn go(&self, way: Way, parts: &[&[u8]]) -> bool {
        {
            let mut out = self.out.borrow_mut();
            let mut n = 0;
            for p in parts {
                let k = p.len().min(OUT - n);
                out.0[n..n + k].copy_from_slice(&p[..k]);
                n += k;
            }
            out.1 = n;
        }
        self.way.set(way);
        let done = self.until(ANSWER_MS, || if let Way::Done(good) = self.way.get() { Some(good) } else { None }).await;
        self.way.set(Way::Free);
        done == Some(true)
    }

    /// A request over endpoint 0 with `data`.
    async fn put(&self, kind: u8, request: u8, value: u16, index: u16, data: &[&[u8]]) -> bool {
        let n: usize = data.iter().map(|d| d.len()).sum();
        self.go(Way::Control(setup(kind, request, value, index, n as u16)), data).await
    }

    /// One that asks for `N` bytes.
    async fn get<const N: usize>(&self, kind: u8, request: u8, value: u16, index: u16) -> Option<[u8; N]> {
        let good = self.go(Way::Control(setup(kind | 0x80, request, value, index, N as u16)), &[]).await;
        super::bytes(&self.out.borrow().0, 0).filter(|_| good)
    }

    /// Data over the bulk endpoint: waits only until it is on its way.
    async fn bulk(&self, parts: &[&[u8]]) -> bool {
        self.go(Way::Data, parts).await
    }

    async fn command(&self, opcode: u16, parts: &[&[u8]]) -> bool {
        let n: usize = parts.iter().map(|p| p.len()).sum();
        let [a, b] = opcode.to_le_bytes();
        let head = [a, b, n as u8];
        let mut all = [&head[..]; 4];
        for (to, p) in all[1..].iter_mut().zip(parts) {
            *to = p;
        }
        self.put(0x20, 0, 0, 0, &all[..1 + parts.len().min(3)]).await
    }

    /// The next event.
    async fn next(&self, ms: u64) -> Option<Said> {
        self.until(ms, || {
            let mut e = self.events.borrow_mut();
            let (first, count) = (e.1, e.2);
            (count > 0).then(|| {
                (e.1, e.2) = ((first + 1) % EVENTS, count - 1);
                let b = &e.0[first];
                Said::of(&[&b[..2 + b[1] as usize]])
            })
        })
        .await
    }

    /// The answer to command `opcode`, after its number: others are of no
    /// use, and no more than some are heard out.
    async fn answer(&self, opcode: u16, ms: u64) -> Option<Said> {
        for _ in 0..32 {
            let e = self.next(ms).await?;
            if e[0] == 0x0E && le16(&e, 3) == Some(opcode) {
                return Some(Said::of(&[&e[5..]]));
            }
        }
        None
    }

    /// A command, and its answer.
    async fn ask_for(&self, opcode: u16, parts: &[&[u8]], ms: u64) -> Option<Said> {
        if !self.command(opcode, parts).await {
            return None;
        }
        self.answer(opcode, ms).await
    }

    /// The same: only what follows a first byte that says that it was done.
    async fn ask(&self, opcode: u16, parts: &[&[u8]]) -> Result<Said, Fault> {
        let a = self.ask_for(opcode, parts, ANSWER_MS).await.ok_or(Fault::Silent)?;
        match a.first() {
            Some(0) => Ok(Said::of(&[&a[1..]])),
            Some(_) => Err(Fault::Refused),
            None => Err(Fault::Silent),
        }
    }
}

/// The first 8 bytes of a request over endpoint 0.
fn setup(kind: u8, request: u8, value: u16, index: u16, len: u16) -> u64 {
    kind as u64 | (request as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (len as u64) << 48
}

/// A file of `FOLDER`, read a part at a time.
struct File<'a> {
    port: &'a Port,
    name: FileName,
    part: [u8; OUT],
    /// Where the part is, and how long.
    at: usize,
    len: usize,
}

fn named(line: Arguments) -> FileName {
    let mut n = FileName::default();
    let _ = core::fmt::Write::write_fmt(&mut n, line);
    n
}

impl core::fmt::Write for FileName {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.put(s.as_bytes());
        Ok(())
    }
}

impl<'a> File<'a> {
    fn open(port: &'a Port, name: FileName) -> Result<File<'a>, Fault> {
        let mut f = File { port, name, part: [0; OUT], at: 0, len: 0 };
        f.load(0).filter(|_| f.len > 0).ok_or(Fault::Missing(name))?;
        port.log(format_args!("bluetooth: loading {}", f.text()));
        Ok(f)
    }

    fn text(&self) -> &str {
        core::str::from_utf8(&self.name).unwrap_or("?")
    }

    fn load(&mut self, at: usize) -> Option<()> {
        let mut path = Packet::<96>::of(&[FOLDER.as_bytes()]);
        path.put(&self.name);
        self.at = at;
        self.len = self.port.outside.read(core::str::from_utf8(&path).ok()?, at as u32, &mut self.part)?.min(OUT);
        Some(())
    }

    /// Fills `into` from byte `at` on. An error if the file ends before.
    fn read(&mut self, at: usize, into: &mut [u8]) -> Result<(), Fault> {
        let mut done = 0;
        while done < into.len() {
            let from = at + done;
            if !(self.at..self.at + self.len).contains(&from) {
                self.load(from).filter(|_| self.len > 0).ok_or(Fault::Damaged(self.name))?;
            }
            let have = &self.part[from - self.at..self.len];
            let n = have.len().min(into.len() - done);
            into[done..done + n].copy_from_slice(&have[..n]);
            done += n;
        }
        Ok(())
    }

    fn get<const N: usize>(&mut self, at: usize) -> Result<[u8; N], Fault> {
        let mut b = [0; N];
        self.read(at, &mut b)?;
        Ok(b)
    }

    fn le32(&mut self, at: usize) -> Result<u32, Fault> {
        self.get(at).map(u32::from_le_bytes)
    }

    /// Its length, `most` at most: a longer one is no firmware.
    fn len(&mut self, most: usize) -> Result<usize, Fault> {
        let (mut low, mut high) = (0, most + 1);
        while high - low > OUT {
            let middle = (low + high) / 2;
            self.load(middle).ok_or(Fault::Damaged(self.name))?;
            if self.len == 0 {
                high = middle;
            } else {
                low = middle;
            }
        }
        self.load(low).ok_or(Fault::Damaged(self.name))?;
        let n = low + self.len;
        if n > most { Err(Fault::Damaged(self.name)) } else { Ok(n) }
    }

    fn damaged(&self) -> Fault {
        Fault::Damaged(self.name)
    }
}

/// Bluetooth's numbers for makers (Assigned Numbers, 7).
const BROADCOM: u16 = 15;
const QUALCOMM: u16 = 29;
const ATHEROS: u16 = 69;
const MEDIATEK: u16 = 70;
const REALTEK: u16 = 93;

/// What the adapter says it is: company, HCI version and revision, LMP
/// subversion.
#[derive(Clone, Copy)]
struct Version {
    company: u16,
    hci: u8,
    revision: u16,
    lmp: u16,
}

async fn version(p: &Port, ms: u64) -> Option<Version> {
    let a = p.ask_for(hci::LOCAL_VERSION, &[], ms).await?;
    Some(Version { hci: *a.get(1)?, revision: le16(&a, 2)?, company: le16(&a, 5)?, lmp: le16(&a, 7)? })
}

/// Gives adapter `id` what it needs, if it needs something.
pub async fn run(p: &Port, id: Id) -> Result<(), Fault> {
    match id.vendor {
        0x8087 => return intel::run(p, id.product).await,
        0x0E8D => return mediatek::run(p).await,
        _ if atheros::is_ar3012(id) => return atheros::ar3012(p).await,
        _ => {}
    }
    // The same modules are sold under many numbers: they say who made them.
    p.command(hci::RESET, &[]).await;
    p.answer(hci::RESET, PROBE_MS).await;
    let Some(v) = version(p, PROBE_MS).await else {
        // MediaTek's may say nothing at all yet.
        return match mediatek::is_it(p).await {
            true => mediatek::run(p).await,
            false => Err(Fault::Silent),
        };
    };
    match v.company {
        REALTEK => realtek::run(p, v).await?,
        QUALCOMM | ATHEROS => atheros::qca(p).await?,
        BROADCOM => broadcom::run(p, id).await?,
        MEDIATEK if mediatek::is_it(p).await => mediatek::run(p).await?,
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests;
