//! What the older controllers (EHCI, OHCI, UHCI: `ehci`, `ohci`, `uhci`)
//! are asked for. Unlike an xHCI one, each is told with every transfer
//! which device it is for and how to reach it.

use super::{hub, setup};

/// An endpoint, and the way to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pipe {
    /// The device's address (0 until it is given one), 7 bits.
    pub addr: u8,
    pub endpoint: u8,
    /// To the PC; endpoint 0's transfers say so themselves.
    pub into: bool,
    /// `hub::LOW`, `FULL` or `HIGH`.
    pub speed: u32,
    /// The most bytes in a packet.
    pub mps: u32,
    /// The high-speed hub that speaks to it for the PC, and its port there;
    /// or (0, 0).
    pub tt: (u8, u8),
}

/// A transfer: at most 64 KiB, in whole pages but for the last.
#[derive(Clone, Copy, Debug)]
pub struct Transfer<'a> {
    pub pipe: Pipe,
    /// A control one's setup packet, and where it is in memory (8 bytes).
    pub setup: Option<(u64, u64)>,
    pub bufs: &'a [u64],
    pub len: u32,
    /// The data toggle of the first packet (bulk and interrupt).
    pub toggle: bool,
}

pub const MAX: u32 = 65536;

/// How a transfer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// So many bytes moved; the toggle of the pipe's next packet.
    Done(u32, bool),
    /// The device refused.
    Stall,
    /// It does not answer, or speaks nonsense.
    Broken,
}

/// The pieces of the buffers of a transfer, each `size` bytes but the last
/// (`size` divides a page): where, how long.
pub fn pieces(bufs: &[u64], len: u32, size: u32) -> impl Iterator<Item = (u64, u32)> + '_ {
    const PAGE: u32 = crate::memory::PAGE as u32;
    let len = len.min(bufs.len() as u32 * PAGE).min(MAX);
    (0..len.div_ceil(size)).map(move |i| {
        let at = i * size;
        (bufs[(at / PAGE) as usize] + (at % PAGE) as u64, (len - at).min(size))
    })
}

/// The transfers of at most `most` bytes (whole pages) that move `len`
/// bytes of `bufs`: the pages of each, how long it is. None is empty.
pub fn parts(bufs: &[u64], len: u32, most: u32) -> impl Iterator<Item = (&[u64], u32)> {
    const PAGE: u32 = crate::memory::PAGE as u32;
    let used = (len.div_ceil(PAGE) as usize).min(bufs.len());
    let each = (most / PAGE).max(1) as usize;
    bufs[..used].chunks(each).enumerate().map(move |(i, part)| (part, (len - (i * each) as u32 * PAGE).min(part.len() as u32 * PAGE)))
}

/// The toggle after `packets` packets from one with `toggle`.
pub fn after(toggle: bool, packets: u32) -> bool {
    toggle != (packets % 2 == 1)
}

/// How many interrupt endpoints a controller listens to: each is asked
/// every `EVERY` ms, `s` in the frames where `frame % EVERY == s % EVERY`.
pub const EARS: usize = 16;
pub const EVERY: usize = 8;

/// Reports longer than a packet come in up to so many.
pub const EAR_PACKETS: u32 = 8;

impl Pipe {
    /// Its packets have to be split by a hub on the way.
    pub fn split(&self) -> bool {
        self.speed != hub::HIGH && self.tt.0 != 0
    }

    /// The requests for the hub to forget a split of this control or bulk
    /// endpoint that did not end: until then it may do no other (USB 2,
    /// 11.24.2.3). Which way a control one went, it is not told.
    pub fn forget(&self) -> impl Iterator<Item = u64> {
        let what = self.endpoint as u16 & 0xF | (self.addr as u16 & 0x7F) << 4 | if self.endpoint == 0 { 0 } else { 2 << 11 };
        let (control, into) = (self.endpoint == 0, self.into);
        // Hubs start with one translator for all ports: number 1.
        [false, true].into_iter().filter(move |&w| control || w == into).map(move |w| setup(0x23, 8, what | (w as u16) << 15, 1, 0))
    }
}
