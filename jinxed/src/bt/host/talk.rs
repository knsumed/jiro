//! The microphone of headsets: their serial line (`rfcomm`), what they say
//! on it (`hfp`), and the synchronous link that carries `voice` while a
//! program listens. That is all they do then: the sound that goes to them
//! goes that way too, with less in it, and the better way again after.

use super::*;
use crate::bt::hfp::{Did, Gateway};
use crate::bt::rfcomm::{self, Line};
use crate::bt::voice::Voice;

/// How long (ms) after the sound arcane asks for the line itself: most
/// headsets do.
const LINE_MS: u64 = 3_000;
/// How long the link for the microphone stays once a program that keeps it
/// does not listen: it may go on at once. What is heard then is given to
/// nobody.
const LINGER_MS: u64 = 1_500;
const OFFER_MS: u64 = 3_000;
const LINK_MS: u64 = 10_000;
/// When it did not work.
const AGAIN_MS: u64 = 10_000;

/// Of a link of headphones: its serial line.
#[derive(Default)]
pub(super) struct Headset {
    channel: Option<usize>,
    line: Option<Line>,
    gate: Option<Gateway>,
    /// Its number was asked for, and found.
    asked: bool,
    theirs: Option<u8>,
}

impl Headset {
    fn ready(&self) -> bool {
        self.line.is_some() && self.gate.as_ref().is_some_and(|g| g.ready)
    }

    pub(super) fn percent(&self) -> Option<u8> {
        self.gate.as_ref()?.battery
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// It was offered a codec.
    Offered,
    /// Its link was asked for, in the way of this number.
    Asked(usize),
    /// It is there: its handle.
    On(u16),
    Ending(u16),
}

pub(super) struct Talk {
    /// The headset's other link.
    handle: u16,
    step: Step,
    since: u64,
    voice: Voice,
}

impl Talk {
    pub(super) fn is_with(&self, handle: u16) -> bool {
        self.handle == handle
    }
}

/// What the adapter, and its driver, can carry.
#[derive(Clone, Copy, Default)]
pub(super) struct Roads {
    pub narrow: bool,
    pub wide: bool,
}

/// The link as it is asked for: the longest delay (ms), whether it is said
/// again, and the packets not to use (all of the faster ones, or but the
/// shortest) or to use. The profile's T2 and T1 for mSBC; S4, S3, S1 and D1
/// for CVSD, and D0, which every adapter knows.
const WIDE: [(u16, u8, u16); 2] = [(0x0D, 2, 0x0380), (0x08, 2, 0x03C8)];
const NARROW: [(u16, u8, u16); 4] = [(0x0C, 2, 0x0380), (0x0A, 1, 0x0380), (0x07, 1, 0x03C8), (0xFFFF, 0xFF, 0x03C5)];

impl Host {
    /// What the driver can carry: voice as it is, and mSBC.
    pub fn carries(&mut self, narrow: bool, wide: bool) {
        self.roads = Roads { narrow, wide };
    }

    fn wide(&self) -> bool {
        self.roads.wide && self.clear
    }

    /// Calls `f` with the headset of link `i`, and what sends on its line.
    fn with_headset<R>(&mut self, i: usize, f: impl FnOnce(&mut Headset, &mut dyn FnMut(&[u8])) -> R) -> Option<R> {
        self.with_audio(i, |a| a.headset.channel, |a, send| f(&mut a.headset, send))
    }

    /// Sends what `f` says, on the line.
    fn on_line<R>(&mut self, i: usize, f: impl FnOnce(&mut Gateway, &mut dyn FnMut(&[u8])) -> R) -> Option<R> {
        self.with_headset(i, |h, send| {
            let (line, gate) = (h.line.as_mut()?, h.gate.as_mut()?);
            Some(f(gate, &mut |b| line.write(b, send)))
        })?
    }

    /// The line's channel is open.
    pub(super) fn headset_open(&mut self, i: usize, c: usize, by_them: bool) {
        let (now, can) = (self.now, self.wide());
        let Some(h) = self.links[i].as_mut().and_then(|l| l.audio.as_mut()).map(|a| &mut a.headset) else { return };
        (h.channel, h.asked, h.gate) = (Some(c), true, Some(Gateway::new(can)));
        self.with_headset(i, |h, send| h.line = Some(Line::new(now, h.theirs.filter(|_| !by_them), send)));
    }

    /// Channel `c` is closed. Whether it was the line's.
    pub(super) fn headset_closed(&mut self, i: usize, c: usize) -> bool {
        let Some(l) = self.links[i].as_mut() else { return false };
        let handle = l.handle;
        let Some(h) = l.audio.as_mut().map(|a| &mut a.headset).filter(|h| h.channel == Some(c)) else { return false };
        // It is not asked for again: it may call.
        *h = Headset { asked: true, theirs: h.theirs, ..Headset::default() };
        if self.talk.as_ref().is_some_and(|t| t.handle == handle) {
            self.end_talk();
        }
        self.changed = true;
        true
    }

    pub(super) fn headset_data(&mut self, i: usize, packet: &[u8], w: &mut dyn World) {
        let mut heard = Packet::<1024>::default();
        let did = self.with_headset(i, |h, send| h.line.as_mut()?.receive(packet, send, &mut |b| heard.put(b))).flatten();
        if did == Some(rfcomm::Did::Closed) {
            return self.close_line(i);
        }
        let mut all = [None; 8];
        let mut n = 0;
        self.on_line(i, |g, send| {
            g.receive(&heard, send, &mut |d| {
                if let Some(place) = all.get_mut(n) {
                    (*place, n) = (Some(d), n + 1);
                }
            })
        });
        for d in all.into_iter().flatten() {
            match d {
                Did::Ready => {
                    let wide = self.on_line(i, |g, _| g.wide());
                    w.log(format_args!("bluetooth: headset ready (mSBC: {}, microphone: {})", wide == Some(true), self.roads.narrow));
                }
                Did::Battery(_) => self.changed = true,
                Did::Codec(wide) => {
                    let handle = self.links[i].as_ref().map(|l| l.handle);
                    if self.wanted() && self.talk.as_ref().is_some_and(|t| Some(t.handle) == handle && t.step == Step::Offered) {
                        self.ask_link(wide, 0);
                    }
                }
            }
        }
    }

    /// Closes the line's channel.
    fn close_line(&mut self, i: usize) {
        let Some(l) = self.links[i].as_mut() else { return };
        let Some(c) = l.audio.as_ref().and_then(|a| a.headset.channel) else { return };
        let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
        l.channels.close(c, &mut |cid, p| out.send(room, handle, false, cid, p));
    }

    /// What it says of its line: its number.
    pub(super) fn headset_found(&mut self, i: usize, line: Option<u8>) {
        let Some(l) = self.links[i].as_mut() else { return };
        let Some(h) = l.audio.as_mut().map(|a| &mut a.headset) else { return };
        h.theirs = line;
        if line.is_some() && l.channels.of(psm::RFCOMM).is_none() {
            let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
            l.channels.connect(psm::RFCOMM, &mut |cid, p| out.send(room, handle, false, cid, p));
        }
    }

    /// From the timer, for link `i`, whose sound is there.
    pub(super) fn headset_tick(&mut self, i: usize) {
        let now = self.now;
        if self.with_headset(i, |h, _| h.line.as_mut()?.tick(now)).flatten().is_some() {
            self.close_line(i);
        }
        let Some(l) = self.links[i].as_mut() else { return };
        let Some(h) = l.audio.as_mut().map(|a| &mut a.headset) else { return };
        if !h.asked && now.saturating_sub(l.since) > LINE_MS {
            h.asked = true;
            // Its services are asked for in a channel that closes by itself.
            if l.channels.of(psm::RFCOMM).is_none() {
                let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                l.channels.connect(psm::SDP, &mut |cid, p| out.send(room, handle, false, cid, p));
            }
        }
    }

    // ---- The microphone.

    fn headset(&self) -> Option<usize> {
        let i = self.headphones()?;
        let h = &self.links[i].as_ref()?.audio.as_ref()?.headset;
        (self.roads.narrow && h.ready()).then_some(i)
    }

    /// Is there a microphone?
    pub fn hears(&self) -> bool {
        self.headset().is_some()
    }

    /// Something is on, or about to be: the sound goes the other way.
    pub(super) fn talks(&self, i: usize) -> bool {
        self.links[i].as_ref().is_some_and(|l| self.talk.as_ref().is_some_and(|t| t.handle == l.handle))
    }

    /// The microphone may be on.
    fn wanted(&self) -> bool {
        self.listened.is_some_and(|t| self.now.saturating_sub(t) < LINGER_MS)
    }

    /// From the timer: `hear` gets what the microphone heard, if a program
    /// listens; `held`: one has it, and may go on. False if there is none.
    pub fn record(&mut self, listen: bool, held: bool, hear: &mut dyn FnMut(&[i16]), w: &mut dyn World) -> bool {
        let now = self.now;
        if listen {
            self.listened = Some(now);
        } else if !held {
            self.listened = None;
        }
        let wanted = self.wanted();
        let at = self.headset();
        if let Some(t) = self.talk.as_mut() {
            let late = now.saturating_sub(t.since);
            match t.step {
                Step::On(link) => {
                    t.voice.record(|b| if listen { hear(b) });
                    if !wanted {
                        (t.step, t.since) = (Step::Ending(link), now);
                        self.command(hci::DISCONNECT, &[&link.to_le_bytes(), &[hci::USER_ENDED]]);
                        w.log(format_args!("bluetooth: microphone off"));
                    }
                }
                Step::Offered if !wanted => self.end_talk(),
                Step::Offered if late > OFFER_MS => self.ask_link(false, 0),
                Step::Asked(_) if late > LINK_MS => self.no_talk(w),
                Step::Ending(_) if late > LINK_MS => self.end_talk(),
                _ => {}
            }
        } else if let Some(i) = at.filter(|_| listen && self.not_before <= now) {
            let handle = self.links[i].as_ref().map_or(0, |l| l.handle);
            self.talk = Some(Talk { handle, step: Step::Offered, since: now, voice: Voice::new(false) });
            let can = self.wide();
            let wide = self.on_line(i, |g, _| g.wide()) == Some(true) && can;
            if self.on_line(i, |g, send| g.offer(wide, send)) != Some(true) {
                self.ask_link(false, 0);
            }
        }
        at.is_some()
    }

    /// Asks for the link, in the way of number `way`.
    fn ask_link(&mut self, wide: bool, way: usize) {
        let now = self.now;
        let Some(t) = self.talk.as_mut() else { return };
        let ways: &[_] = if wide { &WIDE } else { &NARROW };
        let Some(&(delay, again, packets)) = ways.get(way) else { return };
        // 8000 bytes a second each way; 16-bit samples of which the adapter
        // makes CVSD, or bytes it leaves alone.
        let rate = 8_000u32.to_le_bytes();
        let voice = if wide { 0x63u16 } else { 0x60 };
        if t.voice.wide != wide {
            t.voice = Voice::new(wide);
        }
        (t.step, t.since) = (Step::Asked(way), now);
        let handle = t.handle.to_le_bytes();
        self.command(hci::SYNCHRONOUS_CONNECTION, &[&handle, &rate, &rate, &delay.to_le_bytes(), &voice.to_le_bytes(), &[again], &packets.to_le_bytes()]);
    }

    /// The link did not come so: another way, or the other codec.
    pub(super) fn link_refused(&mut self, why: u8, w: &mut dyn World) {
        let Some((Step::Asked(way), wide, handle)) = self.talk.as_ref().map(|t| (t.step, t.voice.wide, t.handle)) else { return };
        w.log(format_args!("bluetooth: no link for the microphone (mSBC: {}, way {}): {:#04x}", wide, way, why));
        if !self.wanted() {
            return self.end_talk();
        }
        if way + 1 < if wide { WIDE.len() } else { NARROW.len() } {
            return self.ask_link(wide, way + 1);
        }
        let i = self.link(handle).filter(|_| wide);
        let Some(i) = i else { return self.no_talk(w) };
        if let Some(t) = self.talk.as_mut() {
            (t.step, t.since) = (Step::Offered, self.now);
        }
        if self.on_line(i, |g, send| g.offer(false, send)) != Some(true) {
            self.ask_link(false, 0);
        }
    }

    /// Event 0x2C: the link is there, or is not.
    pub(super) fn link_came(&mut self, p: &[u8], w: &mut dyn World) -> Option<()> {
        let (status, link, kind) = (*p.first()?, le16(p, 1)? & 0xFFF, *p.get(9)?);
        if status != 0 {
            self.link_refused(status, w);
            return Some(());
        }
        let (now, wanted) = (self.now, self.wanted());
        let Some(t) = self.talk.as_mut().filter(|t| wanted && matches!(t.step, Step::Asked(_))) else {
            // Nobody waits for it any more.
            if self.talk.as_ref().is_some_and(|t| matches!(t.step, Step::Asked(_))) {
                self.end_talk();
            }
            self.command(hci::DISCONNECT, &[&link.to_le_bytes(), &[hci::USER_ENDED]]);
            return Some(());
        };
        (t.step, t.since) = (Step::On(link), now);
        w.log(format_args!("bluetooth: microphone on ({}, {})", if t.voice.wide { "mSBC" } else { "CVSD" }, if kind == 2 { "eSCO" } else { "SCO" }));
        Some(())
    }

    /// Link `link` ended. Whether it was the microphone's.
    pub(super) fn link_ended(&mut self, link: u16) -> bool {
        let ours = self.talk.as_ref().is_some_and(|t| matches!(t.step, Step::On(l) | Step::Ending(l) if l == link));
        if ours {
            self.end_talk();
        }
        ours
    }

    fn no_talk(&mut self, w: &mut dyn World) {
        w.log(format_args!("bluetooth: the microphone does not start"));
        self.not_before = self.now + AGAIN_MS;
        self.end_talk();
    }

    pub(super) fn end_talk(&mut self) {
        let Some(t) = self.talk.take() else { return };
        if let Some(i) = self.link(t.handle) {
            self.rest(i);
        }
    }

    // ---- What the driver carries.

    /// The voice link, while there is one: its handle, and whether it is
    /// mSBC.
    pub fn voice(&self) -> Option<(u16, bool)> {
        self.talk.as_ref().and_then(|t| if let Step::On(l) = t.step { Some((l, t.voice.wide)) } else { None })
    }

    /// Fills `b` with what is to be sent on it next.
    pub fn next_voice(&mut self, b: &mut [u8]) {
        match self.talk.as_mut() {
            Some(t) => t.voice.send(b),
            None => b.fill(0),
        }
    }

    pub fn heard_voice(&mut self, b: &[u8], whole: bool) {
        self.talk.iter_mut().for_each(|t| t.voice.receive(b, whole));
    }

    /// The sound for link `i`, which talks.
    pub(super) fn voice_play(&mut self, mix: &mut dyn FnMut(&mut [i16])) -> bool {
        match self.talk.as_mut().filter(|t| matches!(t.step, Step::On(_))) {
            Some(t) => {
                t.voice.play(mix);
                true
            }
            None => false,
        }
    }
}
