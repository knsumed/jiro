//! Intel HD Audio controllers (every PC since 2005; QEMU `-device
//! intel-hda -device hda-duplex`): sound out and the microphone, 48 000
//! frames a second, 16-bit, left and right. The codecs behind it are
//! `jinxed::hda`'s.
//!
//! As the AC'97 (`ac97.rs`), the card plays a ring of 32 buffers of 10 ms by
//! itself and the timer fills the next ones. It never stops: what it played
//! is made silent, so a late jinxed is heard as silence, not as an echo. The
//! microphone fills a ring of its own, only while a program listens.

use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};

use jinxed::hda::{self, Codec, Ins, Outs, FORMAT, STREAM, STREAM_IN};
use jinxed::memory::frames::FrameAllocator;

use crate::arch::clock::{delay_us, until_us};
use crate::serial::Serial;
use crate::{mmio, pci};

const BUFFERS: u32 = 32;
const FRAMES: usize = 480;
const BUFFER_BYTES: u32 = FRAMES as u32 * 4;
/// Buffers filled beyond the one that plays.
const AHEAD: u32 = 4;
/// Ticks between two looks at the headphone socket.
const LOOK: u32 = 50;

// Controller registers.
const CAPS: u64 = 0x00;
const CONTROL: u64 = 0x08;
const CODECS: u64 = 0x0E;
const INTERRUPTS: u64 = 0x20;
const CORB: u64 = 0x40;
const RIRB: u64 = 0x50;
const STREAMS: u64 = 0x80;
const STREAM_LEN: u64 = 0x20;

// In the page of our tables.
const LIST_AT: u64 = 0;
const CORB_AT: u64 = 1024;
const RIRB_AT: u64 = 2048;

fn until(us: u32, f: impl FnMut() -> bool) -> bool {
    until_us(us as u64, f)
}

/// Sends what is at `at` out of the CPU's cache: some controllers read and
/// write memory without asking it.
fn flush(at: u64, len: u64) {
    for line in (at & !63..at + len).step_by(64) {
        // SAFETY: our own memory, mapped.
        unsafe { core::arch::asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags)) };
    }
    unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)) };
}

/// The controller, and the codec it talks to.
struct Link {
    regs: u64,
    /// Our page of tables, then the buffers.
    base: u64,
    codec: u32,
    /// Entries in the ring of commands, and of answers.
    corb: u32,
    rirb: u32,
    /// The PC: its number in the controller's PCI registers.
    board: u32,
}

impl Link {
    fn r8(&self, at: u64) -> u8 {
        // SAFETY: a register of the mapped card.
        unsafe { read_volatile((self.regs + at) as *const u8) }
    }
    fn r16(&self, at: u64) -> u16 {
        unsafe { read_volatile((self.regs + at) as *const u16) }
    }
    fn r32(&self, at: u64) -> u32 {
        unsafe { read_volatile((self.regs + at) as *const u32) }
    }
    fn w8(&self, at: u64, v: u8) {
        unsafe { write_volatile((self.regs + at) as *mut u8, v) }
    }
    fn w16(&self, at: u64, v: u16) {
        unsafe { write_volatile((self.regs + at) as *mut u16, v) }
    }
    fn w32(&self, at: u64, v: u32) {
        unsafe { write_volatile((self.regs + at) as *mut u32, v) }
    }

    /// Out of reset, with its two rings running. The codecs there are, a
    /// bit each.
    fn start(&mut self) -> Option<u16> {
        self.w32(CONTROL, 0);
        if !until(10_000, || self.r32(CONTROL) & 1 == 0) {
            return None;
        }
        delay_us(200);
        self.w32(CONTROL, 1);
        if !until(10_000, || self.r32(CONTROL) & 1 != 0) {
            return None;
        }
        self.without_dsp();
        // The codecs have 521 µs to say they are there.
        delay_us(2000);
        self.w32(INTERRUPTS, 0);
        self.corb = self.ring(CORB, self.base + CORB_AT);
        self.rirb = self.ring(RIRB, self.base + RIRB_AT);
        self.w16(CORB + 8, 0);
        // The read pointer to 0: some say it is done, some never do.
        self.w16(CORB + 10, 0x8000);
        until(1000, || self.r16(CORB + 10) & 0x8000 != 0);
        self.w16(CORB + 10, 0);
        until(1000, || self.r16(CORB + 10) & 0x8000 == 0);
        self.w16(RIRB + 8, 0x8000);
        self.w16(RIRB + 10, 1);
        self.w8(CORB + 12, 2);
        // Bit 0 too, though no interrupt comes: QEMU goes on to the next
        // command only once the answer's mark is taken away.
        self.w8(RIRB + 12, 3);
        Some(self.r16(CODECS) & 0x7FFF)
    }

    /// Stops the ring at `at`, puts it in memory at `mem`; its entries.
    fn ring(&self, at: u64, mem: u64) -> u32 {
        self.w8(at + 12, 0);
        until(1000, || self.r8(at + 12) & 2 == 0);
        self.w32(at, mem as u32);
        self.w32(at + 4, (mem >> 32) as u32);
        let size = self.r8(at + 14);
        let (code, entries) = match size >> 4 {
            c if c & 4 != 0 => (2, 256),
            c if c & 2 != 0 => (1, 16),
            c if c & 1 != 0 => (0, 2),
            _ => (size & 3, 256),
        };
        self.w8(at + 14, size & !3 | code);
        entries
    }
}

impl Link {
    /// The streams go to the codecs, not through a signal processor that the
    /// firmware may have turned on (bit 30: "global processing").
    fn without_dsp(&self) {
        let mut at = self.r32(0x14) as u64 & 0xFFFF;
        // The page that is mapped has all there are.
        for _ in 0..8 {
            if !(0x80..0xFF8).contains(&at) || at % 4 != 0 {
                return;
            }
            let v = self.r32(at);
            if v >> 16 & 0xFFF == 3 {
                self.w32(at + 4, self.r32(at + 4) & !(3 << 30));
            }
            at = v as u64 & 0xFFFF;
        }
    }

    /// Stream `stream` out of reset, with the 32 buffers after the page
    /// `base`, for the converters of `tag`. Not started.
    fn stream(&self, stream: u64, base: u64, tag: u8) -> Option<()> {
        self.w8(stream, 0);
        until(1000, || self.r8(stream) & 2 == 0);
        self.w8(stream, 1);
        until(1000, || self.r8(stream) & 1 != 0);
        self.w8(stream, 0);
        if !until(1000, || self.r8(stream) & 1 == 0) {
            return None;
        }
        let list = base + LIST_AT;
        for i in 0..BUFFERS as u64 {
            let e = (list + i * 16) as *mut u32;
            let at = base + 4096 + i * BUFFER_BYTES as u64;
            // SAFETY: an entry of our list.
            unsafe {
                *e = at as u32;
                *e.add(1) = (at >> 32) as u32;
                *e.add(2) = BUFFER_BYTES;
                *e.add(3) = 0;
            }
        }
        flush(base, 16 * 4096);
        self.w32(stream + 0x18, list as u32);
        self.w32(stream + 0x1C, (list >> 32) as u32);
        self.w32(stream + 0x08, BUFFERS * BUFFER_BYTES);
        self.w16(stream + 0x0C, BUFFERS as u16 - 1);
        self.w16(stream + 0x12, FORMAT);
        self.w8(stream + 2, tag << 4);
        Some(())
    }
}

impl Codec for Link {
    fn board(&self) -> u32 {
        self.board
    }

    fn ask(&mut self, node: u8, verb: u32) -> Option<u32> {
        let had = self.r16(RIRB + 8) as u32 % self.rirb;
        let at = (self.r16(CORB + 8) as u32 + 1) % self.corb;
        let slot = self.base + CORB_AT + at as u64 * 4;
        // SAFETY: an entry of our ring.
        unsafe { write_volatile(slot as *mut u32, self.codec << 28 | (node as u32) << 20 | verb & 0xF_FFFF) };
        flush(slot, 4);
        self.w16(CORB + 8, at as u16);
        if !until(2000, || self.r16(RIRB + 8) as u32 % self.rirb != had) {
            return None;
        }
        let slot = self.base + RIRB_AT + ((had + 1) % self.rirb) as u64 * 8;
        flush(slot, 8);
        let answer = unsafe { read_volatile(slot as *const u32) };
        self.w8(RIRB + 13, 0b101);
        Some(answer)
    }
}

pub struct Azalia {
    link: Link,
    /// Registers of the stream that plays.
    stream: u64,
    /// The next buffer to fill, and the next to make silent.
    next: u32,
    played: u32,
    outs: Outs,
    /// Ticks to the next look at the sockets; None once the codec was
    /// silent.
    look: Option<u32>,
    mic: Option<Mic>,
}

/// What it records with.
struct Mic {
    ins: Ins,
    /// Its page of the list, then its buffers.
    base: u64,
    /// The next buffer to read, and the ticks to the next look at the
    /// sockets; None: it does not record now.
    on: Option<(u32, u32)>,
}

impl Azalia {
    /// The first controller with something to listen to behind it: a PC
    /// often has another one, for its screens.
    pub fn init(frames: &mut FrameAllocator) -> Option<Azalia> {
        // A page of tables, then the buffers.
        let mut base = None;
        // Intel's with a signal processor beside it (laptops since about 2018)
        // say they are something else. Without a program in the processor they
        // are as the others, but for the microphones wired to it; OpenBSD
        // uses them so. (Intel's AC'97 has no memory in its first BAR.)
        let dsp = |d: &pci::Device| d.vendor_device().0 == 0x8086 && matches!(d.class(), (4, 1 | 0x80, _));
        for dev in pci::devices().filter(|d| d.class().0 == 4 && d.class().1 == 3 || dsp(d)) {
            let Some(phys) = dev.memory_bar(0) else { continue };
            let at = match base {
                Some(at) => at,
                None => *base.insert(frames.alloc_contiguous(16)?),
            };
            // Its traffic is of the first class, the one that always works.
            // Others than Intel's have something else there.
            if dev.vendor_device().0 == 0x8086 {
                dev.write(0x44, dev.read(0x44) & !7);
            }
            let Some(regs) = mmio::map(frames, phys, 0x1000) else { continue };
            // SAFETY: the frames just taken; no card uses them yet.
            unsafe { core::ptr::write_bytes(at as *mut u8, 0, 16 * 4096) };
            dev.enable_memory_and_dma();
            let mut link = Link { regs, base: at, codec: 0, corb: 256, rirb: 256, board: dev.read(0x2C) };
            if let Some(codecs) = link.start() {
                for codec in (0..15).filter(|c| codecs & 1 << c != 0) {
                    link.codec = codec;
                    let outs = hda::set_up(&mut link);
                    // For the report: which codec is in which PC.
                    let id = link.ask(0, 0xF0000).unwrap_or(0);
                    let (vendor, product) = dev.vendor_device();
                    let b = link.board;
                    let _ = write!(Serial, "hda: {vendor:04x}:{product:04x}{}, codec {codec} is {id:08x}, PC {:04x}:{:04x}: ", if dsp(&dev) { " used without its DSP" } else { "" }, b as u16, b >> 16);
                    if let Some(outs) = outs {
                        for o in outs.iter() {
                            let _ = write!(Serial, "{:?} {:02x}{}, ", o.kind, o.pin, if o.senses { " (says if plugged)" } else { "" });
                        }
                        let mut card = Azalia::play(link, outs)?;
                        card.mic = card.find_mic(frames);
                        let _ = writeln!(Serial, "{}", if card.hears() { "hears" } else { "no microphone" });
                        return Some(card);
                    }
                    let _ = writeln!(Serial, "nothing to listen to");
                }
            }
            // It must not read our memory any more.
            link.w32(CONTROL, 0);
            if !until(10_000, || link.r32(CONTROL) & 1 == 0) {
                dev.write(4, dev.read(4) & 0xFFFF & !0b100);
                base = None;
            }
        }
        None
    }

    /// Starts the first output stream: silence, until `tick`.
    fn play(link: Link, outs: Outs) -> Option<Azalia> {
        let caps = link.r16(CAPS) as u64;
        if caps >> 12 == 0 {
            return None;
        }
        let stream = STREAMS + (caps >> 8 & 0xF) * STREAM_LEN;
        link.stream(stream, link.base, STREAM)?;
        link.w8(stream, 2);
        Some(Azalia { link, stream, next: 1, played: 0, outs, look: Some(LOOK), mic: None })
    }

    fn find_mic(&mut self, frames: &mut FrameAllocator) -> Option<Mic> {
        // Its first stream is one that records.
        if self.link.r16(CAPS) >> 8 & 0xF == 0 {
            return None;
        }
        let ins = Ins::find(&mut self.link)?;
        let base = frames.alloc_contiguous(16)?;
        // SAFETY: the frames just taken.
        unsafe { core::ptr::write_bytes(base as *mut u8, 0, 16 * 4096) };
        Some(Mic { ins, base, on: None })
    }

    /// Is there a microphone?
    pub fn hears(&self) -> bool {
        self.mic.is_some()
    }

    /// Every timer tick: `hear` gets what the microphone heard since the
    /// last one, if a program listens.
    pub fn record(&mut self, listen: bool, hear: impl FnMut(&[i16])) {
        if self.listen(listen, hear).is_none() {
            // The codec, or the stream, does not answer any more.
            self.link.w8(STREAMS, 0);
            self.mic = None;
        }
    }

    fn listen(&mut self, listen: bool, mut hear: impl FnMut(&[i16])) -> Option<()> {
        let Some(mic) = self.mic.as_mut() else { return Some(()) };
        let link = &mut self.link;
        let Some((mut next, look)) = mic.on.filter(|_| listen) else {
            if listen {
                mic.ins.follow(link)?;
                link.stream(STREAMS, mic.base, STREAM_IN)?;
                link.w8(STREAMS, 2);
                mic.on = Some((0, LOOK));
            } else if mic.on.take().is_some() {
                link.w8(STREAMS, 0);
            }
            return Some(());
        };
        let now = link.r32(STREAMS + 4) / BUFFER_BYTES % BUFFERS;
        while next != now {
            let at = mic.base + 4096 + (next * BUFFER_BYTES) as u64;
            // The CPU may still have what was there before.
            flush(at, BUFFER_BYTES as u64);
            // SAFETY: one of its buffers, which the card does not fill now.
            hear(unsafe { core::slice::from_raw_parts(at as *const i16, FRAMES * 2) });
            next = (next + 1) % BUFFERS;
        }
        if look == 0 {
            mic.ins.follow(link)?;
        }
        mic.on = Some((next, look.checked_sub(1).unwrap_or(LOOK)));
        Some(())
    }

    fn buffer(&self, i: u32) -> &'static mut [i16] {
        let at = self.link.base + 4096 + (i * BUFFER_BYTES) as u64;
        // SAFETY: one of our buffers, which the card does not play now.
        unsafe { core::slice::from_raw_parts_mut(at as *mut i16, FRAMES * 2) }
    }

    fn sent(&self, i: u32) {
        flush(self.link.base + 4096 + (i * BUFFER_BYTES) as u64, BUFFER_BYTES as u64);
    }

    /// Called on every timer tick: silence behind what plays, `mix` before.
    pub fn tick(&mut self, mut mix: impl FnMut(&mut [i16])) {
        let now = self.link.r32(self.stream + 4) / BUFFER_BYTES % BUFFERS;
        while self.played != now {
            self.buffer(self.played).fill(0);
            self.sent(self.played);
            self.played = (self.played + 1) % BUFFERS;
        }
        // Behind the card: from the next one on.
        if (self.next + BUFFERS - now) % BUFFERS > AHEAD + 1 || self.next == now {
            self.next = (now + 1) % BUFFERS;
        }
        while (self.next + BUFFERS - now) % BUFFERS <= AHEAD {
            mix(self.buffer(self.next));
            self.sent(self.next);
            self.next = (self.next + 1) % BUFFERS;
        }
        self.look = match self.look {
            Some(0) => self.outs.follow(&mut self.link).map(|()| LOOK),
            Some(n) => Some(n - 1),
            None => None,
        };
    }
}
