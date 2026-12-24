//! Sound: the card (`azalia.rs`, `ac97.rs`) and the streams of programs (`jinxed::mixer`).
//!
//! The timer fills the card from the mixer; the `sound` syscall fills the
//! streams. Both run in jinxed with interrupts off, never in the middle of
//! each other: the timer only fires in ring 3 or while jinxed is idle.

use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::mixer::{Streams, MAX_STREAMS};
use jinxed::tasks::Outcome;

use crate::ac97::Ac97;
use crate::azalia::Azalia;

/// Samples a stream holds: half a second.
const RING: usize = 8192;

enum Card {
    Hda(Azalia),
    Ac97(Ac97),
}

static mut CARD: Option<Card> = None;
static mut STREAMS: Option<Streams<'static>> = None;
static mut VOLUME: u8 = 80;

fn card() -> Option<&'static mut Card> {
    unsafe { (*addr_of_mut!(CARD)).as_mut() }
}

fn streams() -> Option<&'static mut Streams<'static>> {
    unsafe { (*addr_of_mut!(STREAMS)).as_mut() }
}

/// Looks for a sound card. Its name if there is one, ready to play.
pub fn init(frames: &mut FrameAllocator) -> Option<&'static str> {
    let card = match Azalia::init(frames) {
        Some(c) => Card::Hda(c),
        None => Card::Ac97(Ac97::init(frames)?),
    };
    let rings = frames.alloc_contiguous((MAX_STREAMS * RING / 4096) as u64)?;
    let rings: [&'static mut [u8]; MAX_STREAMS] = core::array::from_fn(|i| {
        // SAFETY: frames just taken for the rings, one slice each, for ever.
        unsafe { core::slice::from_raw_parts_mut((rings as usize + i * RING) as *mut u8, RING) }
    });
    unsafe {
        *addr_of_mut!(STREAMS) = Some(Streams::new(rings));
        *addr_of_mut!(CARD) = Some(card);
    }
    tick();
    name()
}

pub fn name() -> Option<&'static str> {
    Some(match card()? {
        Card::Hda(_) => "HD Audio",
        Card::Ac97(_) => "AC'97",
    })
}

/// Every timer tick: keep the card playing the mix.
pub fn tick() {
    let (Some(card), Some(streams)) = (card(), streams()) else { return };
    let volume = unsafe { VOLUME };
    let mix = |buf: &mut [i16]| streams.mix(buf, volume);
    match card {
        Card::Hda(c) => c.tick(mix),
        Card::Ac97(c) => c.tick(mix),
    }
}

/// Queues what fits of `data` for task `task`. `None` if there is no card
/// or every stream is taken.
pub fn push(task: u32, data: &[u8]) -> Option<usize> {
    let streams = streams()?;
    if data.is_empty() {
        return Some(0);
    }
    let i = streams.open(task)?;
    Some(streams.push(i, data))
}

/// Task `task` ended: what it queued plays to the end if it ended by
/// itself, else it stops at once.
pub fn ended(task: u32, outcome: Outcome) {
    if let Some(streams) = streams() {
        streams.close(task, matches!(outcome, Outcome::Exited(_)));
    }
}

pub fn volume() -> u8 {
    unsafe { VOLUME }
}

pub fn set_volume(v: u8) {
    unsafe { VOLUME = v.min(100) };
}
