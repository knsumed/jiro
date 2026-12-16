//! The Intel 8254x network card ("e1000"), as QEMU offers it by default and
//! older PCs have it. One receive and one transmit ring of 32 legacy
//! descriptors with 2 KiB buffers, in frames; no interrupts: `netdev` asks
//! for frames on every timer tick.

use core::ptr::{read_volatile, write_volatile};

use kiro::memory::frames::FrameAllocator;
use kiro::memory::{device_memory_ok, MemRegion, PAGE};

use crate::arch::outb;
use crate::{mmio, pci};

/// The cards this driver knows: 82540EM (QEMU's default), 82545EM, 82543GC,
/// 82544GC.
const IDS: [u16; 5] = [0x100E, 0x100F, 0x1004, 0x1008, 0x100C];

const CTRL: u64 = 0x0000;
const STATUS: u64 = 0x0008;
const EERD: u64 = 0x0014;
const IMC: u64 = 0x00D8;
const RCTL: u64 = 0x0100;
const TCTL: u64 = 0x0400;
const TIPG: u64 = 0x0410;
const RDBAL: u64 = 0x2800;
const RDBAH: u64 = 0x2804;
const RDLEN: u64 = 0x2808;
const RDH: u64 = 0x2810;
const RDT: u64 = 0x2818;
const TDBAL: u64 = 0x3800;
const TDBAH: u64 = 0x3804;
const TDLEN: u64 = 0x3808;
const TDH: u64 = 0x3810;
const TDT: u64 = 0x3818;
const MTA: u64 = 0x5200;
const RAL: u64 = 0x5400;
const RAH: u64 = 0x5404;

const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_RST: u32 = 1 << 26;
/// Receive: on, broadcasts, 2 KiB buffers, CRC taken off.
const RCTL_ON: u32 = 1 << 1 | 1 << 15 | 1 << 26;
/// Transmit: on, short packets padded, collision values for full duplex.
const TCTL_ON: u32 = 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12;

const N: usize = 32;
const BUF: usize = 2048;
/// Descriptor bits.
const DD: u8 = 1;
const EOP: u8 = 1 << 1;
const CMD_EOP: u8 = 1;
const CMD_IFCS: u8 = 1 << 1;
const CMD_RS: u8 = 1 << 3;

/// A receive or transmit descriptor (the legacy layout): the buffer, its
/// length, and the bits the card and kiro hand each other.
#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u16,
    /// receive: checksum; transmit: checksum offset and command
    a: u8,
    b: u8,
    status: u8,
    errors: u8,
    special: u16,
}

pub struct E1000 {
    regs: u64,
    rx: u64,
    rx_bufs: u64,
    rx_next: usize,
    tx: u64,
    tx_bufs: u64,
    tx_next: usize,
    mac: [u8; 6],
}

fn delay_us(us: u32) {
    for _ in 0..us {
        unsafe { outb(0x80, 0) };
    }
}

fn zeroed(frames: &mut FrameAllocator, pages: u64) -> Option<u64> {
    let at = frames.alloc_contiguous(pages)?;
    unsafe { core::ptr::write_bytes(at as *mut u8, 0, (pages * PAGE) as usize) };
    Some(at)
}

impl E1000 {
    fn rd(&self, r: u64) -> u32 {
        unsafe { read_volatile((self.regs + r) as *const u32) }
    }

    fn wr(&self, r: u64, v: u32) {
        unsafe { write_volatile((self.regs + r) as *mut u32, v) }
    }

    fn desc(ring: u64, i: usize) -> *mut Desc {
        (ring + (i * 16) as u64) as *mut Desc
    }

    /// Finds the first card of `IDS`, resets it and starts both rings.
    pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<E1000> {
        let dev = pci::devices().find(|d| {
            let (v, id) = d.vendor_device();
            v == 0x8086 && IDS.contains(&id)
        })?;
        let (phys, size) = dev.memory_bar_sized(0)?;
        if size < 0x20000 || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) {
            return None;
        }
        dev.enable_memory_and_dma();
        let regs = mmio::map(frames, phys, 0x20000)?;
        let rx = zeroed(frames, 1)?;
        let rx_bufs = zeroed(frames, (N * BUF) as u64 / PAGE)?;
        let tx = zeroed(frames, 1)?;
        let tx_bufs = zeroed(frames, (N * BUF) as u64 / PAGE)?;
        let mut card = E1000 { regs, rx, rx_bufs, rx_next: 0, tx, tx_bufs, tx_next: 0, mac: [0; 6] };

        card.wr(IMC, u32::MAX);
        card.wr(CTRL, card.rd(CTRL) | CTRL_RST);
        delay_us(2000);
        for _ in 0..1000 {
            if card.rd(CTRL) & CTRL_RST == 0 {
                break;
            }
            delay_us(100);
        }
        card.wr(IMC, u32::MAX);
        card.wr(CTRL, (card.rd(CTRL) | CTRL_SLU | CTRL_ASDE) & !CTRL_RST);
        card.mac = card.read_mac()?;
        for k in 0..128 {
            card.wr(MTA + 4 * k, 0);
        }

        for i in 0..N {
            let d = Desc { addr: rx_bufs + (i * BUF) as u64, len: 0, a: 0, b: 0, status: 0, errors: 0, special: 0 };
            unsafe { write_volatile(Self::desc(rx, i), d) };
        }
        card.wr(RDBAL, rx as u32);
        card.wr(RDBAH, (rx >> 32) as u32);
        card.wr(RDLEN, (N * 16) as u32);
        card.wr(RDH, 0);
        card.wr(RDT, N as u32 - 1);
        card.wr(RCTL, RCTL_ON);

        for i in 0..N {
            // Marked done, so that every slot is free at the start.
            let d = Desc { addr: tx_bufs + (i * BUF) as u64, len: 0, a: 0, b: 0, status: DD, errors: 0, special: 0 };
            unsafe { write_volatile(Self::desc(tx, i), d) };
        }
        card.wr(TDBAL, tx as u32);
        card.wr(TDBAH, (tx >> 32) as u32);
        card.wr(TDLEN, (N * 16) as u32);
        card.wr(TDH, 0);
        card.wr(TDT, 0);
        card.wr(TCTL, TCTL_ON);
        card.wr(TIPG, 0x0060_200A);
        let _ = card.rd(STATUS);
        Some(card)
    }

    /// The address in the receive filter (the card fills it from its
    /// EEPROM at reset), else the EEPROM's first three words.
    fn read_mac(&self) -> Option<[u8; 6]> {
        let (lo, hi) = (self.rd(RAL), self.rd(RAH));
        if hi & 1 << 31 != 0 && (lo != 0 || hi & 0xFFFF != 0) {
            let [a, b, c, d] = lo.to_le_bytes();
            let [e, f, _, _] = hi.to_le_bytes();
            return Some([a, b, c, d, e, f]);
        }
        let mut mac = [0u8; 6];
        for w in 0..3u32 {
            self.wr(EERD, 1 | w << 8);
            let mut v = None;
            for _ in 0..1000 {
                let r = self.rd(EERD);
                if r & 1 << 4 != 0 {
                    v = Some((r >> 16) as u16);
                    break;
                }
                delay_us(10);
            }
            let [x, y] = v?.to_le_bytes();
            mac[2 * w as usize] = x;
            mac[2 * w as usize + 1] = y;
        }
        self.wr(RAL, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        self.wr(RAH, u32::from_le_bytes([mac[4], mac[5], 0, 0]) | 1 << 31);
        Some(mac)
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Hands each frame received since the last call to `f`, at most `N`.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        for _ in 0..N {
            let p = Self::desc(self.rx, self.rx_next);
            let d = unsafe { read_volatile(p) };
            if d.status & DD == 0 {
                return;
            }
            let len = (d.len as usize).min(BUF);
            if d.status & EOP != 0 && d.errors == 0 {
                let buf = self.rx_bufs + (self.rx_next * BUF) as u64;
                // SAFETY: our own buffer, `len` within it.
                f(unsafe { core::slice::from_raw_parts(buf as *const u8, len) });
            }
            unsafe { write_volatile(p, Desc { status: 0, ..d }) };
            self.wr(RDT, self.rx_next as u32);
            self.rx_next = (self.rx_next + 1) % N;
        }
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        let p = Self::desc(self.tx, self.tx_next);
        let d = unsafe { read_volatile(p) };
        if d.status & DD == 0 || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let buf = self.tx_bufs + (self.tx_next * BUF) as u64;
        // SAFETY: our own buffer, the frame fits.
        unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), buf as *mut u8, frame.len()) };
        let d = Desc { len: frame.len() as u16, a: 0, b: CMD_EOP | CMD_IFCS | CMD_RS, status: 0, errors: 0, special: 0, ..d };
        unsafe { write_volatile(p, d) };
        self.tx_next = (self.tx_next + 1) % N;
        self.wr(TDT, self.tx_next as u32);
        true
    }
}
