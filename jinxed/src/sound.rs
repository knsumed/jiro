//! Sound: the PC's card (`azalia.rs`, `pcisound.rs`, `vsound.rs`), the one
//! plugged in on USB (`xhci/audio.rs`) and Bluetooth headphones (`bluetooth.rs`), of which the
//! last that came plays while it is there; and the streams of programs
//! (`jinxed::mixer`).
//!
//! The timer fills the card from the mixer; the `sound` and `play` syscalls
//! fill the streams. Both run in jinxed with interrupts off, never in the middle of
//! each other: the timer only fires in ring 3 or while jinxed is idle.

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jinxed::ac97::Ac97;
use jinxed::ensoniq;
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::mixer::{Player, Streams, MAX_STREAMS, OUT_RATE, PLAYER_FRAMES};
use jinxed::tasks::Outcome;

use crate::azalia::Azalia;
use crate::lx::snd;
use crate::nics::Regs;
use crate::process;
use crate::serial::Serial;
use crate::{bluetooth, pcisound, sched, vsound};
use crate::xhci::audio as usb;

/// Samples a stream holds: half a second.
const RING: usize = 8192;

enum Card {
    Hda(Azalia),
    Ac97(Ac97<Regs>),
    AudioPci(ensoniq::Card<Regs>),
    Virtio(vsound::Card),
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

/// Where the sound can go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Own,
    Usb,
    Bluetooth,
}

struct Outputs {
    /// The first of these that is there plays.
    order: [Output; 3],
    /// Those there, a bit each.
    there: u8,
    playing: Option<Output>,
    /// Another plays since jsh's task last asked.
    news: bool,
    /// The volume before the headphones, which have their own.
    before: u8,
    /// How late headphones are, in ms.
    late: u32,
}

static mut OUTPUTS: Outputs = Outputs { order: [Output::Own, Output::Usb, Output::Bluetooth], there: 0, playing: None, news: false, before: 80, late: 0 };

fn outputs() -> &'static mut Outputs {
    // SAFETY: as for the streams.
    unsafe { &mut *addr_of_mut!(OUTPUTS) }
}

impl Outputs {
    fn first(&self) -> Option<Output> {
        self.order.into_iter().find(|&o| self.there >> o as u8 & 1 != 0)
    }

    /// `there` are now: one that just came plays, but the PC's own card,
    /// which was there all along.
    fn now(&mut self, there: u8) {
        let new = there & !self.there;
        for o in [Output::Usb, Output::Bluetooth].into_iter().filter(|&o| new >> o as u8 & 1 != 0) {
            let at = self.order.iter().position(|&k| k == o).unwrap_or(0);
            self.order[..=at].rotate_right(1);
        }
        self.there = there;
    }
}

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
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<&'static str> {
    let card = find(frames, ram);
    let rings = frames.alloc_contiguous((MAX_STREAMS * RING / 4096) as u64)?;
    let rings: [&'static mut [u8]; MAX_STREAMS] = core::array::from_fn(|i| {
        // SAFETY: frames just taken for the rings, one slice each, for ever.
        unsafe { core::slice::from_raw_parts_mut((rings as usize + i * RING) as *mut u8, RING) }
    });
    unsafe {
        *addr_of_mut!(STREAMS) = Some(Streams::new(rings));
        *addr_of_mut!(CARD) = card;
    }
    let o = outputs();
    (o.there, o.playing) = if unsafe { (*addr_of_mut!(CARD)).is_some() } { (1, Some(Output::Own)) } else { (0, None) };
    tick();
    name()
}

fn find(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Card> {
    let kept = frames.keep(true);
    let card = Azalia::init(frames)
        .map(Card::Hda)
        .or_else(|| pcisound::ac97(frames, ram).map(Card::Ac97))
        .or_else(|| pcisound::ensoniq(frames).map(Card::AudioPci))
        .or_else(|| vsound::Card::init(frames, ram).map(Card::Virtio));
    frames.keep(kept);
    card
}

/// After a sleep: the card is started again, and plays on what programs have
/// queued.
pub fn woken(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    let card = find(frames, ram);
    // SAFETY: jsh's task, while the timer leaves the devices alone.
    unsafe { *addr_of_mut!(CARD) = card };
}

pub fn name() -> Option<&'static str> {
    match outputs().playing {
        Some(Output::Usb) => return Some("USB audio"),
        Some(Output::Bluetooth) => return Some("Bluetooth"),
        _ => {}
    }
    Some(match card()? {
        Card::Hda(_) => "HD Audio",
        Card::Ac97(_) => "AC'97",
        Card::AudioPci(c) => c.chip.name(),
        Card::Virtio(_) => "virtio-sound",
    })
}

/// The output that plays, if there are two to choose from.
pub fn choice() -> Option<&'static str> {
    (outputs().there.count_ones() > 1).then(name)?
}

/// The next one plays, until another comes.
pub fn next_output() {
    let o = outputs();
    if let Some(at) = o.first().and_then(|f| o.order.iter().position(|&k| k == f)) {
        o.order[at..].rotate_left(1);
    }
}

/// Whether another output plays since the last call; and that one is
/// Bluetooth.
pub fn news() -> Option<bool> {
    let o = outputs();
    core::mem::take(&mut o.news).then_some(o.playing == Some(Output::Bluetooth))
}

/// Frames mixed and not heard yet: 40 ms on any card, and what headphones
/// need besides.
pub fn late() -> u64 {
    let o = outputs();
    (40 + if o.playing == Some(Output::Bluetooth) { o.late as u64 } else { 0 }) * OUT_RATE as u64 / 1000
}

/// The headphones' own volume changed, or was told for the first time.
pub fn their_volume(v: u8) {
    if outputs().playing == Some(Output::Bluetooth) {
        set_volume(v);
    }
}

/// Is there a microphone: one on USB, or the PC's?
pub fn hears() -> bool {
    usb::hears()
        || bluetooth::hears()
        || match card() {
            Some(Card::Hda(c)) => c.hears(),
            Some(Card::Ac97(_) | Card::AudioPci(_)) => true,
            Some(Card::Virtio(c)) => c.hears(),
            None => false,
        }
}

/// What the card that plays, or the one that records, is called.
pub fn card_name(records: bool) -> &'static str {
    match records {
        true if bluetooth::hears() && (outputs().playing == Some(Output::Bluetooth) || !usb::hears()) => "Bluetooth",
        true if usb::hears() => "USB audio",
        _ => name().unwrap_or("arcane"),
    }
}

/// The microphone's own key: programs hear nothing until the next press.
static DEAF: AtomicBool = AtomicBool::new(false);

/// True if the microphone is off now.
pub fn microphone_key() -> bool {
    !DEAF.fetch_xor(true, Relaxed)
}

fn hear(heard: &[i16]) {
    if DEAF.load(Relaxed) {
        snd::hear(&[0; 2 * OUT_RATE / 100][..heard.len().min(2 * OUT_RATE / 100)]);
    } else {
        snd::hear(heard);
    }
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
    // Those that do not play go on, silent, to be ready when the one that
    // does leaves.
    let o = outputs();
    let first = o.first();
    let mut to = |out: Output, buf: &mut [i16], volume| if first == Some(out) { mix(buf, volume) } else { buf.fill(0) };
    let on_usb = usb::play(volume, |buf: &mut [i16], volume| to(Output::Usb, buf, volume));
    let phones = bluetooth::play((first == Some(Output::Bluetooth)).then_some(volume), &mut |buf, volume| to(Output::Bluetooth, buf, volume));
    let own = |buf: &mut [i16]| to(Output::Own, buf, volume);
    match card() {
        Some(Card::Hda(c)) => c.tick(own),
        Some(Card::Ac97(c)) => c.tick(own),
        Some(Card::AudioPci(c)) => c.tick(own),
        Some(Card::Virtio(c)) => c.tick(own),
        None => {}
    }
    // Programs go on as fast as the clock, not as such a card.
    if matches!(card(), Some(Card::Virtio(c)) if c.broken()) {
        // SAFETY: as in `woken`; its memory stays the device's.
        unsafe { *addr_of_mut!(CARD) = None };
    }
    // Nothing hears the programs, but they go on, as fast as the clock.
    const TICK: usize = 2 * OUT_RATE / crate::arch::pit::HZ as usize;
    if first.is_none() {
        mix(&mut [0; TICK], volume);
    }
    o.now((card().is_some() as u8) << Output::Own as u8 | (on_usb as u8) << Output::Usb as u8 | (phones.is_some() as u8) << Output::Bluetooth as u8);
    let listen = snd::listening();
    // A headset's microphone comes before the PC's, and first that of the
    // one that plays.
    let phones_first = o.playing == Some(Output::Bluetooth);
    let phones_hear = phones_first && bluetooth::record(listen, snd::held(), hear);
    let mut own = !usb::record(listen && !phones_hear, hear) && listen && !phones_hear;
    if !phones_first {
        own &= !bluetooth::record(own, snd::held(), hear);
    }
    match card() {
        Some(Card::Hda(c)) => c.record(own, hear),
        Some(Card::Ac97(c)) => c.record(own, hear),
        Some(Card::AudioPci(c)) => c.record(own, hear),
        Some(Card::Virtio(c)) => c.record(own, hear),
        None => {}
    }
    // The microphone was taken out: programs hear nothing, but they go on.
    if listen && !hears() {
        snd::hear(&[0; TICK]);
    }
    o.late = phones.map_or(0, |p| p.late);
    let was = o.playing;
    o.playing = o.first();
    if was != o.playing {
        // Headphones that have a volume of their own keep it, and the one
        // before comes back after them.
        if o.playing == Some(Output::Bluetooth) {
            o.before = volume;
            phones.and_then(|p| p.volume).iter().for_each(|&v| set_volume(v));
        } else if was == Some(Output::Bluetooth) {
            set_volume(o.before);
        }
        let _ = writeln!(Serial, "sound: now {}", name().unwrap_or("none"));
        o.news = true;
        sched::wake_jsh();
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
