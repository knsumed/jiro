//! MediaTek's chips on PCI Express: which cards have one, where in their
//! window its registers are, how it wakes, and the rings of descriptors in
//! the PC's memory that bytes go through. After Linux' mt76 (mt7921/pci.c,
//! pci_mcu.c, mt792x_core.c, mt792x_dma.c, dma.c, mt76_connac_mac.c) and
//! OpenBSD's if_mwx.c; their notice is in `super`.
//!
//! No interrupts: the rings are looked at once a tick. The memory is the
//! card's for good; it may not reach it before `Rings`, for the driver.

use core::cell::Cell;
use core::sync::atomic::{fence, Ordering::SeqCst};

use super::{le16, le32, load, Bus, Model, Op, Pipe, CHUNK, FRAME_OUT};
use crate::device::Regs;

/// By the numbers in their configuration space. RZ608 and RZ616 are AMD's
/// names; 0B48 is ITTIM.
pub fn card(vendor: u16, device: u16) -> Option<Model> {
    match (vendor, device) {
        (0x14C3, 0x7961 | 0x0608) => Some(Model::Mt7921),
        (0x14C3, 0x7922 | 0x0616) | (0x0B48, 0x7922) => Some(Model::Mt7922),
        (0x14C3, 0x7920) => Some(Model::Mt7920),
        _ => None,
    }
}

/// How much of the registers' window is used.
pub const WINDOW: u64 = 0x10_0000;

/// What the chip calls the places that this driver needs, where they are in
/// the window, and how long they are.
const PLACES: [(u32, u32, u32); 18] = [
    (0x0041_0000, 0x9_0000, 0x1_0000),
    (0x5400_0000, 0x0_2000, 0x1000),
    (0x7C02_0000, 0xD_0000, 0x1_0000),
    (0x7C06_0000, 0xE_0000, 0x1_0000),
    (0x820C_D000, 0x0_F000, 0x1000),
    (0x820D_0000, 0x3_0000, 0x1_0000),
    (0x820E_2000, 0x2_0800, 0x400),
    (0x820E_3000, 0x2_0C00, 0x400),
    (0x820E_4000, 0x2_1000, 0x400),
    (0x820E_5000, 0x2_1400, 0x800),
    (0x820E_7000, 0x2_1E00, 0x200),
    (0x820E_9000, 0x2_3400, 0x200),
    (0x820E_D000, 0x2_4800, 0x800),
    (0x820F_4000, 0xA_1000, 0x400),
    (0x820F_5000, 0xA_1400, 0x800),
    (0x820F_7000, 0xA_1E00, 0x200),
    (0x820F_9000, 0xA_3400, 0x200),
    (0x820F_D000, 0xA_4800, 0x800),
];
/// The others are seen through a window in the window, that this moves.
const MOVES: u32 = 0xF_E24C;
const MOVED: u32 = 0x4_0000;

/// The rings' own registers: `DMA`, and from there on.
const DMA: u32 = 0xD_4000;
const RESET: u32 = DMA + 0x100;
const TOLD: u32 = DMA + 0x1F4;
const INTERRUPTS: u32 = DMA + 0x204;
const RUN: u32 = DMA + 0x208;

/// A ring: where its registers are, where in `MEM` its descriptors, how many,
/// and the first of its buffers.
struct Ring {
    regs: u32,
    at: u64,
    n: u32,
    first: u64,
}

const DESCRIPTOR: u64 = 16;
/// Out: frames, pieces of the program, commands.
const FRAMES: Ring = Ring { regs: DMA + 0x300, at: 0, n: 64, first: 0 };
const PIECES: Ring = Ring { regs: DMA + 0x400, at: 0x400, n: 8, first: 64 };
const COMMANDS: Ring = Ring { regs: DMA + 0x410, at: 0x480, n: 8, first: 72 };
const OUT: [Ring; 3] = [FRAMES, PIECES, COMMANDS];
/// In: events of the loader, events of the program, and frames.
const INTO: [Ring; 3] = [
    Ring { regs: DMA + 0x500, at: 0x500, n: 16, first: 0 },
    Ring { regs: DMA + 0x540, at: 0x600, n: 32, first: 16 },
    Ring { regs: DMA + 0x520, at: 0x800, n: 128, first: 48 },
];
/// The page of descriptors, buffers out, then in.
const OUT_AT: u64 = 0x1000;
const OUT_ROOM: u64 = 2048;
const IN_AT: u64 = OUT_AT + 80 * OUT_ROOM;
const IN_ROOM: u64 = 4096;
/// All of it, in bytes: whole pages, below 4 GiB.
pub const MEM: u64 = IN_AT + 176 * IN_ROOM;
/// What the chip has to know of a frame: 32 bytes, and where it is, 32.
const BEFORE: u64 = 64;
const _: () = assert!(BEFORE as usize + FRAME_OUT <= OUT_ROOM as usize && CHUNK <= OUT_ROOM as usize);
/// Frames of which nothing is heard for so long (ms) are stuck.
const STUCK: u64 = 10_000;

pub struct Card<R> {
    regs: R,
    mem: u64,
    /// Our places in the rings out, and in.
    out: [Cell<u32>; 3],
    into: [Cell<u32>; 3],
    /// Which buffers of `FRAMES` are the card's, a bit each, and when it gave
    /// back one last.
    lent: Cell<u64>,
    back: Cell<u64>,
    /// More of what came is in the next buffer: that is not for us.
    more: [Cell<bool>; 3],
    /// It gave a place that is not one, or is gone.
    pub bad: Cell<bool>,
}

impl<R: Regs> Card<R> {
    /// `mem`: `MEM` bytes of its own, at the address the card sees.
    pub fn new(regs: R, mem: u64) -> Card<R> {
        const ZERO: Cell<u32> = Cell::new(0);
        Card { regs, mem, out: [ZERO; 3], into: [ZERO; 3], lent: Cell::new(0), back: Cell::new(0), more: [const { Cell::new(false) }; 3], bad: Cell::new(false) }
    }

    fn poke(&self, at: u64, b: &[u8]) {
        // SAFETY: the callers' places are inside `MEM`, and where the card
        // does not write.
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), (self.mem + at) as *mut u8, b.len()) }
    }

    /// Where the register `reg` is in the window; it may move for that.
    fn place(&self, reg: u32) -> u64 {
        if reg < WINDOW as u32 {
            return reg as u64;
        }
        if let Some((from, to, _)) = PLACES.iter().find(|(from, _, len)| (*from..from + len).contains(&reg)) {
            return (reg - from + to) as u64;
        }
        let moves = self.regs.r32(MOVES as u64);
        self.regs.w32(MOVES as u64, moves & 0xFFFF_0000 | reg >> 16);
        // Before it is used.
        self.regs.r32(MOVES as u64);
        (MOVED + (reg & 0xFFFF)) as u64
    }

    /// Does what `run` asks for, but for files and waiting, which are the
    /// PC's; `b` is what goes with it.
    pub fn serve(&self, chip: &Bus, op: Op, b: &[u8]) {
        match op {
            Op::Read(reg) => chip.done(Some(&self.regs.r32(self.place(reg)).to_le_bytes())),
            Op::Write(reg, v) => {
                self.regs.w32(self.place(reg), v);
                chip.done(Some(&[]));
            }
            Op::Rings => {
                self.rings(chip.now());
                chip.done(Some(&[]));
            }
            Op::Send(pipe, _) => {
                let sent = self.push(if pipe == Pipe::Program { 1 } else { 2 }, b);
                chip.done(sent.map(|s| if s { &[1u8][..] } else { &[0] }));
            }
            Op::Power => chip.done(Some(&[])),
            Op::File(..) | Op::Length(_) | Op::Wait(_) => {}
        }
    }

    /// Tells the card where its rings are; all start again.
    fn rings(&self, now: u64) {
        self.poke(0, &[0; OUT_AT as usize]);
        for ring in &INTO {
            (0..ring.n).for_each(|i| self.arm(ring, i));
        }
        for (ring, theirs) in OUT.iter().map(|r| (r, 0)).chain(INTO.iter().map(|r| (r, r.n - 1))) {
            let at = ring.regs as u64;
            self.regs.w32(at, (self.mem + ring.at) as u32);
            self.regs.w32(at + 4, ring.n);
            self.regs.w32(at + 12, 0);
            fence(SeqCst);
            self.regs.w32(at + 8, theirs);
        }
        self.out.iter().chain(&self.into).for_each(|c| c.set(0));
        self.more.iter().for_each(|m| m.set(false));
        self.lent.set(0);
        self.back.set(now);
    }

    fn describe(&self, ring: &Ring, i: u32, buf: u64, ctrl: u32) {
        let mut d = [0; DESCRIPTOR as usize];
        d[..4].copy_from_slice(&((self.mem + buf) as u32).to_le_bytes());
        d[4..8].copy_from_slice(&ctrl.to_le_bytes());
        self.poke(ring.at + DESCRIPTOR * i as u64, &d);
    }

    /// Buffer `i` is the card's to write.
    fn arm(&self, ring: &Ring, i: u32) {
        let at = IN_AT + (ring.first + i as u64) * IN_ROOM;
        // One it did not write has nothing in it.
        self.poke(at, &[0; 4]);
        self.describe(ring, i, at, (IN_ROOM as u32) << 16);
    }

    /// Whether ring `i` takes one more: the card has read those before. None:
    /// it says what cannot be.
    fn free(&self, i: usize) -> Option<bool> {
        let (ring, ours) = (&OUT[i], self.out[i].get());
        let read = self.regs.r32(ring.regs as u64 + 12);
        if read >= ring.n {
            self.bad.set(true);
            return None;
        }
        Some((ours + 1) % ring.n != read)
    }

    /// The `len` bytes at `buf` of `MEM` are the ring's next.
    fn go(&self, i: usize, buf: u64, len: usize) {
        let (ring, ours) = (&OUT[i], self.out[i].get());
        self.describe(ring, ours, buf, (len as u32) << 16 | 1 << 30);
        self.out[i].set((ours + 1) % ring.n);
        fence(SeqCst);
        self.regs.w32(ring.regs as u64 + 8, self.out[i].get());
    }

    /// A command, or a piece of the program: whether there was room. None: the
    /// card is out of order.
    fn push(&self, i: usize, b: &[u8]) -> Option<bool> {
        if !self.free(i)? || b.len() > OUT_ROOM as usize {
            return Some(false);
        }
        let buf = OUT_AT + (OUT[i].first + self.out[i].get() as u64) * OUT_ROOM;
        self.poke(buf, b);
        self.go(i, buf, b.len());
        Some(true)
    }

    pub fn has_room(&self) -> bool {
        !self.bad.get() && self.lent.get() != !0 && self.free(0) == Some(true)
    }

    /// The frame `f`, of which the chip has to know `d`.
    pub fn send(&self, d: &[u32; 9], f: &[u8], now: u64) -> bool {
        if f.len() > FRAME_OUT || !self.has_room() {
            return false;
        }
        let i = self.lent.get().trailing_ones();
        let buf = OUT_AT + i as u64 * OUT_ROOM;
        let mut b = [0; BEFORE as usize];
        b.chunks_exact_mut(4).zip(&d[..8]).for_each(|(b, d)| b.copy_from_slice(&d.to_le_bytes()));
        // Its number, and where all of it is.
        b[32..34].copy_from_slice(&(i as u16 | 1 << 15).to_le_bytes());
        b[40..44].copy_from_slice(&((self.mem + buf + BEFORE) as u32).to_le_bytes());
        b[44..46].copy_from_slice(&(f.len() as u16 | 1 << 15).to_le_bytes());
        self.poke(buf, &b);
        self.poke(buf + BEFORE, f);
        if self.lent.get() == 0 {
            self.back.set(now);
        }
        self.lent.set(self.lent.get() | 1 << i);
        self.go(0, buf, BEFORE as usize);
        true
    }

    /// The card is done with these frames.
    fn returned(&self, b: &[u8], now: u64) {
        let count = le16(b, 2) & 0x3FF;
        let mut left = count;
        for at in (8..b.len()).step_by(4) {
            if left == 0 {
                break;
            }
            let w = le32(b, at);
            // Not a frame, but whose those after it were.
            if w >> 31 != 0 {
                continue;
            }
            left -= 1;
            let i = w >> 16 & 0x7FFF;
            if i < 64 {
                self.lent.set(self.lent.get() & !(1 << i));
                self.back.set(now);
            }
        }
    }

    /// What came since: `f` gets the bytes of each buffer. False: frames do
    /// not go out any more.
    pub fn heard(&self, now: u64, mut f: impl FnMut(&mut [u8])) -> bool {
        for (r, ring) in INTO.iter().enumerate() {
            let from = self.into[r].get();
            // Once around at most: it may be faster than this.
            for _ in 0..ring.n {
                let i = self.into[r].get();
                // SAFETY: inside `MEM`; the card writes there meanwhile.
                let ctrl = unsafe { ((self.mem + ring.at + DESCRIPTOR * i as u64 + 4) as *const u32).read_volatile() };
                if ctrl >> 31 == 0 {
                    break;
                }
                fence(SeqCst);
                let len = (ctrl >> 16 & 0x3FFF).min(IN_ROOM as u32) as usize;
                let last = ctrl & 1 << 30 != 0;
                if !self.more[r].replace(!last) && last {
                    // SAFETY: the card is done with this buffer until `arm`
                    // and the write of the place below.
                    let b = unsafe { core::slice::from_raw_parts_mut((self.mem + IN_AT + (ring.first + i as u64) * IN_ROOM) as *mut u8, len) };
                    let own = (le32(b, 0) & 0xFFFF) as usize;
                    if le32(b, 0) >> 27 == 6 {
                        self.returned(&b[..len.min(own)], now);
                    } else {
                        f(b);
                    }
                }
                self.arm(ring, i);
                self.into[r].set((i + 1) % ring.n);
            }
            if from != self.into[r].get() {
                fence(SeqCst);
                self.regs.w32(ring.regs as u64 + 8, (self.into[r].get() + ring.n - 1) % ring.n);
            }
        }
        self.lent.get() == 0 || now < self.back.get() + STUCK
    }
}

/// Whose the chip is: its program's, or the driver's.
const OWNER: u32 = 0x7C06_0010;
const TOP_OWNER: u32 = 0x1806_0010;

/// From whatever state it was left in, to the loader that waits.
pub(super) async fn start(b: &Bus) -> bool {
    b.at("it does not wake");
    // It has to give it away before it can be taken.
    if !owner(b, 1 << 0, 1 << 2).await || !owner(b, 1 << 1, 0).await {
        return b.sure(false);
    }
    let id = b.r(0x7001_0200).await;
    let revision = b.r(0x7001_0204).await;
    b.chip.set(id << 16 | revision & 0xFF);
    if b.model() == Model::Mt7921 && b.r(0x7001_0020).await & 0x80 != 0 {
        b.model.set(Model::Mt7920);
    }
    b.at("its reset");
    b.m(0x1800_0140, 1, 0).await;
    b.wait(50_000).await;
    b.m(0x1800_0140, 0, 1).await;
    if !b.sure(b.until(0x1800_0140, 1 << 4, 1 << 4, 500).await) {
        return false;
    }
    b.at("its rings");
    b.w(INTERRUPTS, 0).await;
    b.w(0x1_0188, 0xFF).await;
    // Nothing moves, and nothing is left of what moved.
    b.m(RUN, 1 | 1 << 2 | 1 << 15 | 1 << 28 | 1 << 27 | 1 << 21, 0).await;
    b.until(RUN, 1 << 1 | 1 << 3, 0, 100).await;
    b.m(DMA + 0x2B0, 1 << 6, 0).await;
    b.m(0x7C02_6004, 0, 1 << 28).await;
    b.m(RESET, 1 << 4 | 1 << 5, 0).await;
    b.m(RESET, 0, 1 << 4 | 1 << 5).await;
    b.wait(20).await;
    b.ask(Op::Rings).await;
    // How much each ring reads ahead: 4, and where that is kept.
    const AHEAD: [(u32, u32); 14] = [
        (0x680, 0), (0x688, 0x40), (0x68C, 0x80), (0x690, 0xC0), (0x694, 0x100), (0x600, 0x140), (0x604, 0x180),
        (0x608, 0x1C0), (0x60C, 0x200), (0x610, 0x240), (0x614, 0x280), (0x618, 0x2C0), (0x640, 0x340), (0x644, 0x380),
    ];
    for (reg, at) in AHEAD {
        b.w(DMA + reg, at << 16 | 4).await;
    }
    b.w(DMA + 0x20C, !0).await;
    b.w(DMA + 0x2F0, 0).await;
    b.m(RUN, 0, 1 << 6 | 1 << 12 | 1 << 30 | 1 << 28 | 3 << 4 | 1 << 11 | 1 << 13 | 1 << 15 | 1 << 21).await;
    b.m(RUN, 0, 1 | 1 << 2).await;
    b.m(0x5400_0120, 0, 1 << 1).await;
    b.m(TOLD, 0, 1).await;
    // An ordinary start, not one of the maker's tests.
    b.w(0x41_F23C, 0).await;
    b.at("it stays its program's");
    b.w(TOP_OWNER, 1 << 1).await;
    if !b.sure(b.until(TOP_OWNER, 1, 0, 500).await) {
        return false;
    }
    // The line may not sleep a little either.
    b.m(0x1_0194, 0, 1 << 8).await;
    b.r(load::STATE).await;
    b.good()
}

async fn owner(b: &Bus, ask: u32, then: u32) -> bool {
    for _ in 0..10 {
        b.w(OWNER, ask).await;
        b.wait(3000).await;
        if b.until(OWNER, 1 << 2, then, 50).await {
            return true;
        }
    }
    false
}

#[cfg(test)]
pub(super) mod tests;
