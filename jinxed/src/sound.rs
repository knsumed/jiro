//! Sound: the PC's card (`azalia.rs`, `ac97.rs`) or the one plugged in on
//! USB (`xhci/audio.rs`), which plays instead while it is there, and the
//! streams of programs (`jinxed::mixer`).
//!
//! The timer fills the card from the mixer; the `sound` and `play` syscalls
//! fill the streams. Both run in jinxed with interrupts off, never in the middle of
//! each other: the timer only fires in ring 3 or while jinxed is idle.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::PAGE;
use jinxed::mixer::{Player, Streams, MAX_STREAMS, OUT_RATE, PLAYER_FRAMES};
use jinxed::tasks::Outcome;

use crate::ac97::Ac97;
use crate::azalia::Azalia;
use crate::lx::snd;
use crate::process;
use crate::serial::Serial;
use crate::xhci::audio as usb;

/// Samples a stream holds: half a second.
const RING: usize = 8192;

enum Card {
    Hda(Azalia),
    Ac97(Ac97),
}

static mut CARD: Option<Card> = None;
static mut STREAMS: Option<Streams<'static>> = None;
/// The programs that play as the card does, their rings taken when they
/// start to.
static mut PLAYERS: [Option<(Player<'static>, u64)>; 4] = [const { None }; 4];
/// The one of them that played last; 0: none.
static mut LAST: u32 = 0;
const PLAYER_PAGES: u64 = (PLAYER_FRAMES * 4) as u64 / PAGE;
static mut VOLUME: u8 = 80;
/// The sound goes to the card on USB.
static mut ON_USB: bool = false;
/// One is there; and the user has the PC's own card play all the same.
static mut USB_THERE: bool = false;
static mut OWN: bool = false;

fn card() -> Option<&'static mut Card> {
    unsafe { (*addr_of_mut!(CARD)).as_mut() }
}

fn streams() -> Option<&'static mut Streams<'static>> {
    unsafe { (*addr_of_mut!(STREAMS)).as_mut() }
}

fn players() -> &'static mut [Option<(Player<'static>, u64)>; 4] {
    unsafe { &mut *addr_of_mut!(PLAYERS) }
}

/// Looks for a sound card. Its name if there is one, ready to play. One on
/// USB may come later.
pub fn init(frames: &mut FrameAllocator) -> Option<&'static str> {
    let card = find(frames);
    let rings = frames.alloc_contiguous((MAX_STREAMS * RING / 4096) as u64)?;
    let rings: [&'static mut [u8]; MAX_STREAMS] = core::array::from_fn(|i| {
        // SAFETY: frames just taken for the rings, one slice each, for ever.
        unsafe { core::slice::from_raw_parts_mut((rings as usize + i * RING) as *mut u8, RING) }
    });
    unsafe {
        *addr_of_mut!(STREAMS) = Some(Streams::new(rings));
        *addr_of_mut!(CARD) = card;
    }
    tick();
    name()
}

fn find(frames: &mut FrameAllocator) -> Option<Card> {
    let kept = frames.keep(true);
    let card = Azalia::init(frames).map(Card::Hda).or_else(|| Ac97::init(frames).map(Card::Ac97));
    frames.keep(kept);
    card
}

/// After a sleep: the card is started again, and plays on what programs have
/// queued.
pub fn woken(frames: &mut FrameAllocator) {
    let card = find(frames);
    // SAFETY: jsh's task, while the timer leaves the devices alone.
    unsafe { *addr_of_mut!(CARD) = card };
}

pub fn name() -> Option<&'static str> {
    if unsafe { ON_USB } {
        return Some("USB audio");
    }
    Some(match card()? {
        Card::Hda(_) => "HD Audio",
        Card::Ac97(_) => "AC'97",
    })
}

/// The output that plays, if there are two to choose from.
pub fn choice() -> Option<&'static str> {
    (unsafe { USB_THERE } && card().is_some()).then(name)?
}

/// The other one plays, until what is on USB is taken out.
pub fn next_output() {
    if choice().is_some() {
        unsafe { OWN = !OWN };
    }
}

/// Is there a microphone: one on USB, or the PC's?
pub fn hears() -> bool {
    usb::hears()
        || match card() {
            Some(Card::Hda(c)) => c.hears(),
            Some(Card::Ac97(_)) => true,
            None => false,
        }
}

/// What the card that plays, or the one that records, is called.
pub fn card_name(records: bool) -> &'static str {
    if records && usb::hears() { "USB audio" } else { name().unwrap_or("arcane") }
}

/// Every timer tick: keep the card playing the mix, and give programs what
/// the microphone hears.
pub fn tick() {
    let Some(streams) = streams() else { return };
    let volume = unsafe { VOLUME };
    let mut mix = |buf: &mut [i16], volume| {
        streams.mix(buf, volume);
        players().iter_mut().flatten().for_each(|p| p.0.mix(buf, volume));
        snd::play(buf, volume);
    };
    // The one that does not play goes on, silent, to be ready when the other
    // leaves.
    let own = unsafe { OWN } && card().is_some();
    let there = usb::play(volume, |buf: &mut [i16], volume| if own { buf.fill(0) } else { mix(buf, volume) });
    unsafe { (USB_THERE, OWN) = (there, own && there) };
    let on_usb = there && !own;
    let own = |buf: &mut [i16]| if on_usb { buf.fill(0) } else { mix(buf, volume) };
    match card() {
        Some(Card::Hda(c)) => c.tick(own),
        Some(Card::Ac97(c)) => c.tick(own),
        // Nothing hears the programs, but they go on.
        None if !on_usb => mix(&mut [0; 2 * OUT_RATE / 100], volume),
        None => {}
    }
    let listen = snd::listening();
    // A headset's microphone comes before the PC's.
    let own = !usb::record(listen, snd::hear) && listen;
    match card() {
        Some(Card::Hda(c)) => c.record(own, snd::hear),
        Some(Card::Ac97(c)) => c.record(own, snd::hear),
        None => {}
    }
    // The microphone was taken out: programs hear nothing, but they go on.
    if listen && !hears() {
        snd::hear(&[0; 2 * OUT_RATE / 100]);
    }
    if on_usb != unsafe { ON_USB } {
        unsafe { ON_USB = on_usb };
        let _ = writeln!(Serial, "sound: now {}", name().unwrap_or("none"));
    }
}

/// Queues what fits of `data` for task `task`. `None` if there is no card
/// or every stream is taken.
pub fn push(task: u32, data: &[u8]) -> Option<usize> {
    name()?;
    let streams = streams()?;
    if data.is_empty() {
        return Some(0);
    }
    let i = streams.open(task)?;
    Some(streams.push(i, data))
}

/// The `play` syscall: queues what fits of `data`, 16-bit, left and right at
/// 48 000 Hz, after forgetting what is queued if `anew`; `held`: it waits.
/// How many bytes it took, and the frames still to play. `None` if there is
/// no card, no memory or no place.
pub fn play(task: u32, data: &[u8], held: bool, anew: bool) -> Option<(usize, usize)> {
    name()?;
    let all = players();
    let i = match all.iter().position(|p| p.as_ref().is_some_and(|p| p.0.task == task)) {
        Some(i) => i,
        None => {
            let i = all.iter().position(Option::is_none)?;
            let at = process::frames().alloc_big(PLAYER_PAGES)?;
            // SAFETY: frames just taken for the ring, given back only once
            // the player is gone; any bytes are numbers.
            let ring = unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(at) as *mut [i16; 2], PLAYER_FRAMES) };
            all[i] = Some((Player::new(task, ring), at));
            i
        }
    };
    let p = &mut all[i].as_mut()?.0;
    if anew {
        p.clear();
    }
    p.held = held;
    let n = p.push(data);
    if n > 0 {
        unsafe { LAST = task };
    }
    Some((n, p.queued()))
}

/// The program the keys of players are for: the last one that played.
pub fn player() -> u32 {
    unsafe { LAST }
}

/// Task `task` ended: what it queued plays to the end if it ended by
/// itself, else it stops at once.
pub fn ended(task: u32, outcome: Outcome) {
    if let Some(streams) = streams() {
        streams.close(task, matches!(outcome, Outcome::Exited(_)));
    }
    for slot in players() {
        if let Some((_, at)) = slot.take_if(|p| p.0.task == task) {
            process::frames().free_contiguous(at, PLAYER_PAGES);
        }
    }
    if player() == task {
        unsafe { LAST = 0 };
    }
}

pub fn volume() -> u8 {
    unsafe { VOLUME }
}

pub fn set_volume(v: u8) {
    unsafe { VOLUME = v.min(100) };
    snd::volume_changed();
}
