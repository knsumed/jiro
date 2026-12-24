//! virtio-net, the network card of virtual machines (QEMU, KVM, VirtualBox),
//! through its legacy I/O ports. Queue 0 receives and queue 1 sends, each
//! with up to 128 buffers of 2 KiB in frames, each buffer two descriptors
//! (the header, then the frame), as legacy devices want them; no interrupts: `netdev` asks for
//! frames on every timer tick, as for the Intel cards.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::PAGE;
use jinxed::nic::virtq::{self, Layout};
use jinxed::nic::{VIRTIO_NET_F_MAC, VIRTIO_NET_F_STATUS, VIRTIO_NET_HDR};

use crate::arch::{inb, inl, inw, outb, outl, outw};
use crate::pci;

// Legacy registers, from the I/O BAR (32 ports).
const FEATURES: u16 = 0x00;
const GUEST_FEATURES: u16 = 0x04;
const QUEUE_PFN: u16 = 0x08;
const QUEUE_SIZE: u16 = 0x0C;
const QUEUE_SELECT: u16 = 0x0E;
const QUEUE_NOTIFY: u16 = 0x10;
const STATUS: u16 = 0x12;
/// The device's own fields (its MAC address first), with MSI-X off.
const CONFIG: u16 = 0x14;

const ACKNOWLEDGE: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FAILED: u8 = 128;

/// Buffers of a queue: half its descriptors, within these.
const MIN_N: u16 = 32;
const MAX_N: u16 = 128;
const PORTS: u16 = 0x20;
const BUF: u64 = 2048;

/// One queue: its memory, layout, buffers, and how far jinxed has read the
/// device's ring and filled its own.
struct Queue {
    mem: u64,
    l: Layout,
    /// How many buffers, `MIN_N` to `MAX_N`.
    n: u16,
    bufs: u64,
    used_seen: u16,
    avail_next: u16,
}

impl Queue {
    fn new(io: u16, frames: &mut FrameAllocator, which: u16) -> Option<Queue> {
        unsafe { outw(io + QUEUE_SELECT, which) };
        let l = Layout::new(unsafe { inw(io + QUEUE_SIZE) })?;
        let n = (l.size / 2).min(MAX_N);
        if n < MIN_N {
            return None;
        }
        let mem = zeroed(frames, l.bytes / PAGE)?;
        let bufs = zeroed(frames, n as u64 * BUF / PAGE)?;
        // The legacy register holds a page number of 32 bits.
        let pfn = u32::try_from(mem / PAGE).ok()?;
        unsafe { outl(io + QUEUE_PFN, pfn) };
        Some(Queue { mem, l, n, bufs, used_seen: 0, avail_next: 0 })
    }

    fn w16(&self, at: u64, v: u16) {
        unsafe { write_volatile((self.mem + at) as *mut u16, v) }
    }

    fn r16(&self, at: u64) -> u16 {
        unsafe { read_volatile((self.mem + at) as *const u16) }
    }

    fn r32(&self, at: u64) -> u32 {
        unsafe { read_volatile((self.mem + at) as *const u32) }
    }

    /// Buffer `i`'s descriptors, 2i and 2i + 1: the header, then `len`
    /// bytes of frame; the device writes them or not.
    fn set_desc(&self, i: u16, len: u32, flags: u16) {
        let buf = self.buf(i);
        let one = |d: u16, addr: u64, len: u32, flags: u16, next: u16| {
            let at = self.mem + self.l.desc(d);
            unsafe {
                write_volatile(at as *mut u64, addr);
                write_volatile((at + 8) as *mut u32, len);
                write_volatile((at + 12) as *mut u16, flags);
                write_volatile((at + 14) as *mut u16, next);
            }
        };
        one(2 * i, buf, VIRTIO_NET_HDR as u32, flags | virtq::NEXT, 2 * i + 1);
        one(2 * i + 1, buf + VIRTIO_NET_HDR as u64, len, flags, 0);
    }

    /// Hands buffer `i` to the device (it is told by `notify`).
    fn offer(&mut self, i: u16) {
        self.w16(self.l.avail_entry(self.avail_next), 2 * i);
        self.avail_next = self.avail_next.wrapping_add(1);
        fence(Ordering::SeqCst);
        self.w16(self.l.avail_idx(), self.avail_next);
    }

    /// How many buffers the device says it is done with, at most `n`: read
    /// once, so a device that keeps saying more cannot keep jinxed here.
    fn done(&self) -> u16 {
        let n = virtq::new_used(self.used_seen, self.r16(self.l.used_idx()), self.l.size).min(self.n);
        // The entries and buffers are read only after the index.
        fence(Ordering::Acquire);
        n
    }

    /// The next buffer the device is done with, and the bytes it wrote
    /// (header included): None for an id that is not one of jinxed's
    /// buffers. Only called `done()` times.
    fn take(&mut self) -> Option<(u16, u32)> {
        let at = self.l.used_entry(self.used_seen);
        self.used_seen = self.used_seen.wrapping_add(1);
        let (id, len) = (self.r32(at), self.r32(at + 4));
        (id % 2 == 0 && id < 2 * self.n as u32).then_some(((id / 2) as u16, len))
    }

    fn buf(&self, i: u16) -> u64 {
        self.bufs + i as u64 * BUF
    }
}

fn zeroed(frames: &mut FrameAllocator, pages: u64) -> Option<u64> {
    let at = frames.alloc_contiguous(pages)?;
    unsafe { core::ptr::write_bytes(at as *mut u8, 0, (pages * PAGE) as usize) };
    Some(at)
}

pub struct VirtioNet {
    io: u16,
    rx: Queue,
    tx: Queue,
    /// Transmit buffers the device has not given back yet.
    tx_busy: [bool; MAX_N as usize],
    tx_next: u16,
    mac: [u8; 6],
    /// It says whether there is a link.
    tells: bool,
}

impl VirtioNet {
    /// Finds the first virtio-net card (legacy or transitional), resets it
    /// and starts both queues.
    pub fn init(frames: &mut FrameAllocator) -> Option<VirtioNet> {
        let dev = pci::devices().find(|d| d.vendor_device() == (0x1AF4, 0x1000))?;
        let io = dev.io_bar(0)?;
        // All 32 ports must be below 0x10000.
        io.checked_add(PORTS)?;
        dev.enable_io_and_dma();
        let tells = unsafe {
            outb(io + STATUS, 0);
            outb(io + STATUS, ACKNOWLEDGE);
            outb(io + STATUS, ACKNOWLEDGE | DRIVER);
            let has = inl(io + FEATURES);
            outl(io + GUEST_FEATURES, has & (VIRTIO_NET_F_MAC | VIRTIO_NET_F_STATUS));
            if has & VIRTIO_NET_F_MAC == 0 {
                outb(io + STATUS, FAILED);
                return None;
            }
            has & VIRTIO_NET_F_STATUS != 0
        };
        let (Some(rx), Some(tx)) = (Queue::new(io, frames, 0), Queue::new(io, frames, 1)) else {
            unsafe { outb(io + STATUS, FAILED) };
            return None;
        };
        let mut mac = [0u8; 6];
        for (i, b) in mac.iter_mut().enumerate() {
            *b = unsafe { inb(io + CONFIG + i as u16) };
        }
        let mut card = VirtioNet { io, rx, tx, tx_busy: [false; MAX_N as usize], tx_next: 0, mac, tells };
        for i in 0..card.rx.n {
            card.rx.set_desc(i, (BUF - VIRTIO_NET_HDR as u64) as u32, virtq::WRITE);
            card.rx.offer(i);
        }
        unsafe {
            outb(io + STATUS, ACKNOWLEDGE | DRIVER | DRIVER_OK);
            outw(io + QUEUE_NOTIFY, 0);
        }
        Some(card)
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn link(&self) -> bool {
        !self.tells || unsafe { inb(self.io + CONFIG + 6) } & 1 != 0
    }

    /// Hands each frame received since the last call to `f`.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        let mut any = false;
        for _ in 0..self.rx.done() {
            // A buffer jinxed did not hand out is not read, nor given back.
            let Some((i, len)) = self.rx.take() else { continue };
            let len = (len as u64).min(BUF) as usize;
            if len > VIRTIO_NET_HDR {
                let buf = self.rx.buf(i) + VIRTIO_NET_HDR as u64;
                // SAFETY: our own buffer, `len` within it.
                f(unsafe { core::slice::from_raw_parts(buf as *const u8, len - VIRTIO_NET_HDR) });
            }
            self.rx.offer(i);
            any = true;
        }
        if any {
            unsafe { outw(self.io + QUEUE_NOTIFY, 0) };
        }
    }

    pub fn has_room(&mut self) -> bool {
        for _ in 0..self.tx.done() {
            if let Some((i, _)) = self.tx.take() {
                self.tx_busy[i as usize] = false;
            }
        }
        !self.tx_busy[self.tx_next as usize]
    }

    /// Queues one frame; false if no buffer is free or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        let i = self.tx_next;
        if !self.has_room() || frame.is_empty() || frame.len() as u64 > BUF - VIRTIO_NET_HDR as u64 {
            return false;
        }
        let buf = self.tx.buf(i);
        // SAFETY: our own buffer: a zero header, then the frame, which fits.
        unsafe {
            core::ptr::write_bytes(buf as *mut u8, 0, VIRTIO_NET_HDR);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), (buf + VIRTIO_NET_HDR as u64) as *mut u8, frame.len());
        }
        self.tx.set_desc(i, frame.len() as u32, 0);
        self.tx_busy[i as usize] = true;
        self.tx.offer(i);
        self.tx_next = (i + 1) % self.tx.n;
        unsafe { outw(self.io + QUEUE_NOTIFY, 1) };
        true
    }
}
