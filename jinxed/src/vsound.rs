//! The driver of virtio-sound, the sound card of virtual machines
//! (`jinxed::virtio_sound` has its messages). Each 10 ms of sound is a
//! message the device keeps until it has played it: the timer fills those
//! that came back. The microphone is the same the other way round, and goes
//! only while a program listens.

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::mixer::OUT_RATE;
use jinxed::nic::virtq::{NEXT, WRITE};
use jinxed::storage::virtio::{modern, COMMON_LEN, DRIVER_OK};
use jinxed::usb::audio::Resample;
use jinxed::virtio_sound::{self as wire, heard, slots, stream, Request, Stream, BYTES, FRAMES, INFO, OK, STREAMS};

use crate::gpu::{negotiate, Queue, READY, STATUS};
use crate::pci;
use crate::regs::{until, Regs};

/// How long the answer to a question may take at boot, in µs.
const WAIT_US: u32 = 1_000_000;
/// Messages of sound on their way, at most; each has three descriptors. To
/// play, each is 10 ms later that a sound is heard; what is recorded waits
/// in them if jinxed is late. Its part of memory: the sound, the stream's number, and what
/// the device says of it.
const SLOTS: usize = 5;
const MIC_SLOTS: usize = 16;
/// So many messages the device could not play, one after the other (it may
/// give them back at once): it is used no more. Half a second of sound.
const BAD: usize = 50;
const SLOT: u64 = 2048;
const HEAD: u64 = 1920;
const SAID: u64 = 1928;
/// Requests on their way, at most, and the part of the page each has: the
/// words, then the answer.
const ASKS: u16 = 8;
const ASK: u64 = 64;
const ANSWER: u64 = 32;
/// Where the streams are described, in the same page.
const INFOS: u64 = 2048;

/// The messages of one stream.
struct Way {
    is: Stream,
    q: Queue,
    mem: Regs,
    /// How many messages there are, and which are the device's.
    slots: usize,
    busy: [bool; MIC_SLOTS],
    resample: Resample,
}

pub struct Card {
    control: Queue,
    page: Regs,
    /// The requests on their way, a bit each.
    asked: u16,
    /// One was refused, and none is made any more.
    refused: bool,
    /// Messages that were not played, since the last that was.
    bad: usize,
    out: Way,
    /// What the resampling left over of the last 10 ms, and how much.
    left: [i16; 2 * FRAMES],
    n_left: usize,
    mic: Option<Way>,
    listens: bool,
}

impl Way {
    fn new(is: Stream, q: Queue, most: usize, frames: &mut FrameAllocator) -> Option<Way> {
        let mem = Regs::frames(frames, (MIC_SLOTS as u64 * SLOT).div_ceil(PAGE))?;
        let (from, to) = if is.records { (is.hz, OUT_RATE as u32) } else { (OUT_RATE as u32, is.hz) };
        Some(Way { is, slots: slots(q.l.size, most), q, mem, busy: [false; MIC_SLOTS], resample: Resample::new(from, to) })
    }

    fn sound(&self, slot: usize) -> &'static mut [i16] {
        // SAFETY: a slot's own memory, which the device is done with.
        unsafe { core::slice::from_raw_parts_mut((self.mem.0 + slot as u64 * SLOT) as *mut i16, 2 * FRAMES) }
    }

    fn offer(&mut self, slot: usize) {
        let (i, at) = (3 * slot as u16, slot as u64 * SLOT);
        let there = self.mem.0 + at;
        self.mem.w32(at + HEAD, self.is.id);
        self.mem.put(at + SAID, &[0, 0]);
        self.q.describe(i, there + HEAD, 4, NEXT);
        self.q.describe(i + 1, there, BYTES, NEXT | if self.is.records { WRITE } else { 0 });
        self.q.describe(i + 2, there + SAID, 8, WRITE);
        self.busy[slot] = true;
        self.q.offer(i);
    }

    /// A message that came back, and the bytes the device wrote.
    fn back(&mut self) -> Option<(usize, u32)> {
        let (i, len) = self.q.done()?;
        let slot = (i as usize / 3).min(MIC_SLOTS - 1);
        // Only the start of one that was on its way.
        let ours = i % 3 == 0 && core::mem::take(&mut self.busy[slot]);
        Some((slot, if ours { len } else { 0 }))
    }
}

impl Card {
    /// Finds the device and starts it. `None` if there is none, or it cannot
    /// play.
    pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Card> {
        let dev = pci::find(0x1AF4, 0x1059)?;
        let m = modern(|at| dev.read(at)).filter(|m| m.config.len >= 12)?;
        dev.enable_memory_and_dma();
        let common = Regs::map(&dev, m.common.bar, m.common.at as u64, COMMON_LEN as u64, frames, ram)?;
        let config = Regs::map(&dev, m.config.bar, m.config.at as u64, 12, frames, ram)?;
        let len = m.notify.len.min(PAGE as u32) as u64;
        let bell = Regs::map(&dev, m.notify.bar, m.notify.at as u64, len, frames, ram)?;
        let card = Card::start(common, config, (bell, m.notify_step as u64, len), frames);
        if card.is_none() {
            common.w8(STATUS, 0);
        }
        card
    }

    fn start(common: Regs, config: Regs, bells: (Regs, u64, u64), frames: &mut FrameAllocator) -> Option<Card> {
        negotiate(common, 0)?;
        let mut queue = |which| Queue::new(common, bells, which, 64, frames);
        let (mut control, mut events) = (queue(wire::CONTROL)?, queue(wire::EVENTS)?);
        let (play, record) = (queue(wire::PLAY)?, queue(wire::RECORD)?);
        let page = Regs::frames(frames, 1)?;
        common.w8(STATUS, READY | DRIVER_OK);
        // It wants room for its news (a stream that waited), which nobody
        // reads: when it is full, the rest is dropped.
        let news = Regs::frames(frames, 1)?;
        for i in 0..events.l.size {
            events.describe(i, news.0 + 8 * i as u64, 8, WRITE);
            events.offer(i);
        }

        let n = config.r32(4).min(STREAMS);
        send(&mut control, page, 0, wire::info(n), INFOS, 4 + n * INFO as u32);
        if !until(WAIT_US, || control.done().is_some()) || page.r32(INFOS) != OK {
            return None;
        }
        let find = |records| (0..n).filter_map(|i| stream(i, &page.bytes(INFOS + 4 + i as u64 * INFO as u64))).find(|s| s.records == records);
        let out = Way::new(find(false)?, play, SLOTS, frames)?;
        let mic = match find(true) {
            Some(s) => Way::new(s, record, MIC_SLOTS, frames),
            None => None,
        };
        let mut card = Card { control, page, asked: 0, refused: false, bad: 0, out, left: [0; 2 * FRAMES], n_left: 0, mic, listens: false };
        for r in card.out.is.ready(card.out.slots as u32) {
            card.ask(r);
        }
        if !until(WAIT_US, || card.answered() || card.refused) || card.refused {
            return None;
        }
        // Something to play first, then it starts.
        (0..card.out.slots).for_each(|i| card.out.offer(i));
        card.ask(card.out.is.start());
        (until(WAIT_US, || card.answered() || card.refused) && !card.refused).then_some(card)
    }

    /// Has the device do `r`; what it says of it is seen later.
    fn ask(&mut self, r: Request) {
        self.answered();
        match (0..ASKS).find(|i| self.asked >> i & 1 == 0) {
            Some(i) if !self.refused => {
                self.asked |= 1 << i;
                send(&mut self.control, self.page, i, r, i as u64 * ASK + ANSWER, 4);
            }
            _ => self.refused = true,
        }
    }

    /// Whether all requests were answered.
    fn answered(&mut self) -> bool {
        // (As many as there are, as in `tick`.)
        for _ in 0..ASKS {
            let Some((i, _)) = self.control.done() else { break };
            let i = i / 2 % ASKS as u32;
            self.asked &= !(1 << i);
            self.refused |= self.page.r32(i as u64 * ASK + ANSWER) != OK;
        }
        self.asked == 0
    }

    /// It does not play what it is given.
    pub fn broken(&self) -> bool {
        self.bad >= BAD
    }

    pub fn hears(&self) -> bool {
        self.mic.is_some()
    }

    /// Called on every timer tick: fills with `mix` what was played.
    pub fn tick(&mut self, mut mix: impl FnMut(&mut [i16])) {
        self.answered();
        // As many as there are: a device that keeps saying more cannot keep
        // jinxed here.
        for _ in 0..SLOTS {
            let Some((slot, _)) = self.out.back() else { break };
            let played = self.out.mem.r32(slot as u64 * SLOT + SAID) == OK;
            self.bad = if played { 0 } else { self.bad + 1 };
        }
        for slot in 0..self.out.slots {
            if self.out.busy[slot] {
                continue;
            }
            let to = self.out.sound(slot);
            let mut n = core::mem::take(&mut self.n_left);
            to[..n].copy_from_slice(&self.left[..n]);
            while n < to.len() {
                let mut block = [0i16; 2 * FRAMES];
                mix(&mut block);
                for x in block.chunks_exact(2) {
                    self.out.resample.push([x[0], x[1]], |x| {
                        if n < to.len() {
                            to[n..n + 2].copy_from_slice(&x);
                            n += 2;
                        } else {
                            self.left[self.n_left..self.n_left + 2].copy_from_slice(&x);
                            self.n_left += 2;
                        }
                    });
                }
            }
            self.out.offer(slot);
        }
    }

    /// Every timer tick: `hear` gets what the microphone heard since the
    /// last one, if a program listens.
    pub fn record(&mut self, listen: bool, mut hear: impl FnMut(&[i16])) {
        if self.refused {
            self.mic = None;
        }
        let Some(mic) = self.mic.as_mut() else { return };
        for _ in 0..MIC_SLOTS {
            let Some((slot, len)) = mic.back() else { break };
            if !listen || !self.listens {
                continue;
            }
            let n = heard(len, mic.mem.r32(slot as u64 * SLOT + SAID)) / 2;
            let mut block = [0i16; 2 * FRAMES];
            let mut k = 0;
            for x in mic.sound(slot)[..n].chunks_exact(2) {
                mic.resample.push([x[0], x[1]], |x| {
                    block[k..k + 2].copy_from_slice(&x);
                    k += 2;
                    if k == block.len() {
                        hear(&block);
                        k = 0;
                    }
                });
            }
            if k > 0 {
                hear(&block[..k]);
            }
        }
        if listen == self.listens {
            if listen {
                for i in 0..mic.slots {
                    if !mic.busy[i] {
                        mic.offer(i);
                    }
                }
            }
            return;
        }
        // All that was asked before is done, and its messages are back.
        if self.asked != 0 || listen && mic.busy != [false; MIC_SLOTS] {
            return;
        }
        self.listens = listen;
        let (is, slots) = (mic.is, mic.slots);
        if listen {
            for r in is.ready(slots as u32) {
                self.ask(r);
            }
            if let Some(mic) = self.mic.as_mut() {
                (0..slots).for_each(|i| mic.offer(i));
            }
            self.ask(is.start());
        } else {
            for r in is.stop() {
                self.ask(r);
            }
        }
    }
}

/// Request `r` in place `i` of the page, its answer of `len` bytes at `to`.
fn send(q: &mut Queue, page: Regs, i: u16, (words, n): Request, to: u64, len: u32) {
    let at = i as u64 * ASK;
    page.put(at, &words[..n]);
    page.w32(to, 0);
    q.describe(2 * i, page.0 + at, 4 * n as u32, NEXT);
    q.describe(2 * i + 1, page.0 + to, len, WRITE);
    q.offer(2 * i);
}
