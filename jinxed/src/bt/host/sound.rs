//! Headphones and speakers on a classic link: their channels, the stream
//! (`avdtp`), what goes in it (`a2dp`), and their buttons (`avrcp`). Those
//! that came last play; the others rest.

use super::*;
use crate::bt::a2dp::Player;
use crate::bt::avdtp::{Did, Session};
use crate::bt::avrcp::{Remote, Said};

/// How long (ms) after the sound the channel for the buttons is asked for:
/// with headphones that called, they may open it themselves.
const BUTTONS_MS: u64 = 500;
const THEIR_BUTTONS_MS: u64 = 2_500;
/// How late (ms) headphones that do not say it are: most, about so.
const LATE_MS: u32 = 150;
/// The same while their microphone is heard.
const TALK_MS: u32 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Mode {
    /// Nothing to hear: their radio rests.
    #[default]
    Rest,
    /// There is, and they were told so.
    Asked,
    /// They just began to listen.
    Fresh,
    On,
    /// They stopped it themselves: not started again before a silence.
    Theirs,
}

#[derive(Default)]
pub(super) struct Audio {
    pub(super) headset: talk::Headset,
    /// The channel for the stream's signals, its own, and the buttons'.
    signals: Option<usize>,
    media: Option<usize>,
    buttons: Option<usize>,
    /// The buttons' channel was asked for.
    asked: bool,
    session: Session,
    pub(super) player: Option<Player>,
    mode: Mode,
    remote: Remote,
}

/// The headphones that play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heard {
    /// The volume they have, in percent, if it is theirs that counts.
    pub volume: Option<u8>,
    /// How late their sound is, in ms.
    pub late: u32,
}

impl Host {
    /// Calls `f` with the sound of link `i`, and what sends in its channel
    /// of the same number.
    pub(super) fn with_audio<R>(&mut self, i: usize, channel: impl Fn(&Audio) -> Option<usize>, f: impl FnOnce(&mut Audio, &mut dyn FnMut(&[u8])) -> R) -> Option<R> {
        let l = self.links[i].as_mut().filter(|l| l.stage != Stage::Ending)?;
        let a = l.audio.as_mut()?;
        let c = l.channels.all[channel(a)?];
        let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
        Some(f(a, &mut |p| {
            if c.state == Channel::Open {
                out.send(room, handle, false, c.theirs, p);
            }
        }))
    }

    /// A channel of headphones is open.
    pub(super) fn audio_open(&mut self, i: usize, c: usize, w: &mut dyn World) {
        let now = self.now;
        let Some(l) = self.links[i].as_mut() else { return };
        let Some(a) = l.audio.as_mut() else { return };
        let ch = l.channels.all[c];
        match ch.psm {
            psm::RFCOMM => self.headset_open(i, c, ch.by_them),
            psm::AVDTP if a.signals.is_none() => (a.signals, a.session) = (Some(c), Session::new(now, ch.by_them)),
            psm::AVDTP if !a.session.media && matches!(a.session.state, avdtp::State::Open) => {
                let Some(p) = a.session.config.and_then(|config| Player::new(config, ch.mtu as usize, 0)) else { return self.no_use(i) };
                let f = p.config.format;
                w.log(format_args!("bluetooth: audio connected ({} Hz, {:?}, {} blocks, {} bits)", f.rate, f.mode, f.blocks, p.config.high));
                (a.media, a.session.media, a.player, a.mode) = (Some(c), true, Some(p), Mode::Rest);
                if l.stage == Stage::Setup {
                    self.up(i);
                }
            }
            psm::AVCTP if a.buttons.is_none() => {
                (a.buttons, a.asked) = (Some(c), true);
                self.with_audio(i, |a| a.buttons, |a, send| a.remote.open(send));
            }
            // One more of what is there already.
            _ => {
                let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                l.channels.close(c, &mut |cid, p| out.send(room, handle, false, cid, p));
            }
        }
    }

    /// Channel `c` is closed. False if they leave with it.
    pub(super) fn audio_closed(&mut self, i: usize, c: usize) -> bool {
        let now = self.now;
        if self.headset_closed(i, c) {
            return true;
        }
        let Some(a) = self.links[i].as_mut().and_then(|l| l.audio.as_mut()) else { return false };
        if a.media == Some(c) {
            // Another may come: the sound waits for it.
            (a.media, a.mode) = (None, Mode::Rest);
            a.session.closed(now);
        } else if a.buttons == Some(c) {
            (a.buttons, a.remote) = (None, Remote::default());
        }
        a.signals != Some(c)
    }

    /// Data in one of their channels.
    pub(super) fn audio_data(&mut self, i: usize, c: usize, packet: &[u8], w: &mut dyn World) {
        let now = self.now;
        let Some(l) = self.links[i].as_mut() else { return };
        let Some(a) = l.audio.as_mut() else { return };
        if a.signals == Some(c) {
            let did = self.with_audio(i, |a| a.signals, |a, send| a.session.receive(packet, now, send));
            self.audio_did(i, did.flatten());
        } else if a.buttons == Some(c) {
            let said = self.with_audio(i, |a| a.buttons, |a, send| a.remote.receive(packet, send)).flatten();
            // The volume of those that do not play is not the PC's.
            if let Some(said) = said.filter(|s| matches!(s, Said::Key(_)) || self.headphones() == Some(i)) {
                w.pressed(said);
            }
        } else if l.channels.all[c].psm == psm::RFCOMM {
            self.headset_data(i, packet, w);
        } else if l.channels.all[c].psm == psm::SDP && l.channels.all[c].by_them {
            let mtu = l.channels.all[c].mtu;
            self.with_audio(i, |_| Some(c), |_, send| sdp::answer(packet, mtu, send));
        }
    }

    fn audio_did(&mut self, i: usize, did: Option<Did>) {
        let (Some(did), Some(l)) = (did, self.links[i].as_mut()) else { return };
        let Some(a) = l.audio.as_mut() else { return };
        match did {
            Did::Connect => {
                let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                if l.channels.connect(psm::AVDTP, &mut |cid, p| out.send(room, handle, false, cid, p)).is_none() {
                    self.no_use(i);
                }
            }
            Did::Started => a.mode = Mode::Fresh,
            Did::Stopped(true) if a.mode != Mode::Rest => a.mode = Mode::Theirs,
            Did::Stopped(_) => a.mode = Mode::Rest,
            Did::Closed => {
                a.mode = Mode::Rest;
                // Its channel goes too: if it closed later, it would take the
                // next stream with it.
                if let Some(c) = a.media.take() {
                    let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                    l.channels.close(c, &mut |cid, p| out.send(room, handle, false, cid, p));
                }
            }
            Did::Failed => self.no_use(i),
        }
    }

    /// From the timer.
    pub(super) fn audio_tick(&mut self, i: usize) {
        let now = self.now;
        let did = self.with_audio(i, |a| a.signals, |a, send| a.session.tick(now, send));
        self.audio_did(i, did.flatten());
        if self.links[i].as_ref().is_some_and(|l| l.stage == Stage::Ready) {
            self.headset_tick(i);
        }
        let Some(l) = self.links[i].as_mut().filter(|l| l.stage == Stage::Ready) else { return };
        let Some(a) = l.audio.as_mut() else { return };
        // Once: many speakers have no buttons.
        if !a.asked && now.saturating_sub(l.since) > if l.by_them { THEIR_BUTTONS_MS } else { BUTTONS_MS } {
            a.asked = true;
            if l.channels.of(psm::AVCTP).is_none() {
                let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                l.channels.connect(psm::AVCTP, &mut |cid, p| out.send(room, handle, false, cid, p));
            }
        }
    }

    /// The link whose headphones play: the last that came.
    pub(super) fn headphones(&self) -> Option<usize> {
        let plays = |l: &Link| l.stage == Stage::Ready && l.audio.as_ref().is_some_and(|a| a.player.is_some());
        (0..LINKS).filter_map(|i| self.links[i].as_ref().filter(|l| plays(l)).map(|l| (l.since, i))).max().map(|m| m.1)
    }

    /// Their microphone is off: they play as before, whatever they stopped
    /// for it.
    pub(super) fn rest(&mut self, i: usize) {
        if let Some(a) = self.links[i].as_mut().and_then(|l| l.audio.as_mut()).filter(|a| a.mode == Mode::Theirs) {
            a.mode = Mode::Rest;
        }
    }

    /// What the headphones that play are called.
    pub fn plays(&self) -> Option<Name> {
        self.links[self.headphones()?].as_ref().map(|l| l.name)
    }

    /// From the timer: keeps the headphones playing what `mix` gives, 48 000
    /// frames a second at the volume it is told. `now`: a clock that never
    /// stops, in microseconds; `volume`: the PC's, if they are what it
    /// sounds through. None if there are none.
    pub fn play(&mut self, now: u64, volume: Option<u8>, mix: &mut dyn FnMut(&mut [i16], u8)) -> Option<Heard> {
        let i = self.headphones()?;
        let ms = self.now;
        for k in (0..LINKS).filter(|&k| k != i) {
            self.with_audio(k, |a| a.signals, |a, send| {
                if a.mode == Mode::On && a.session.suspend(ms, send) {
                    a.mode = Mode::Rest;
                }
            });
        }
        let (heard, playing) = self.with_audio(i, |a| a.signals, |a, _| {
            let late = if a.session.delay == 0 { LATE_MS } else { a.session.delay as u32 / 10 };
            (Heard { volume: a.remote.volume, late }, a.mode == Mode::On)
        })?;
        self.with_audio(i, |a| a.buttons, |a, send| {
            a.remote.plays(playing, send);
            volume.iter().for_each(|&v| a.remote.set(v, ms, send));
        });
        if self.talks(i) {
            // The good sound stops first; what plays before the other way is
            // open is lost.
            let on = self.voice_play(&mut |b| mix(b, volume.unwrap_or(0)));
            self.with_audio(i, |a| a.signals, |a, send| {
                if matches!(a.mode, Mode::On | Mode::Fresh) && a.session.suspend(ms, send) {
                    a.mode = Mode::Rest;
                }
                if let Some(p) = a.player.as_mut().filter(|_| !on) {
                    p.skip(now, &mut |b| mix(b, 0));
                }
            });
            return Some(Heard { late: TALK_MS, ..heard });
        }
        // One volume: theirs, or the mixer's.
        let loud = if heard.volume.is_some() { 100 } else { volume.unwrap_or(0) };
        let mix: &mut dyn FnMut(&mut [i16]) = &mut |b| mix(b, loud);

        let waiting = self.out.waiting(self.links[i].as_ref()?);
        let mut stop = false;
        let mut start = false;
        self.links[i].as_mut()?.audio.as_mut().and_then(|a| {
            let p = a.player.as_mut()?;
            match a.mode {
                Mode::Rest => start = p.rest(now, mix),
                Mode::Theirs if p.skip(now, mix) => a.mode = Mode::Rest,
                Mode::Fresh => {
                    // It may have been made anew meanwhile.
                    if let Some(new) = a.session.config.filter(|c| *c != p.config) {
                        let mtu = p.mtu;
                        *p = Player::new(new, mtu, now)?;
                    }
                    p.start(now);
                    a.mode = Mode::On;
                }
                _ => {}
            }
            Some(())
        });
        let Some(l) = self.links[i].as_mut() else { return Some(heard) };
        if let Some(a) = l.audio.as_mut().filter(|a| a.mode == Mode::On) {
            let theirs = a.media.map(|c| l.channels.all[c]).filter(|c| c.state == Channel::Open).map(|c| c.theirs);
            if let (Some(p), Some(theirs)) = (a.player.as_mut(), theirs) {
                let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                stop = !p.play(now, waiting, mix, &mut |b| out.queue(room, handle, false, theirs, b, true));
            }
        }
        if start || stop {
            self.with_audio(i, |a| a.signals, |a, send| {
                if start && a.session.start(ms, send) {
                    a.mode = Mode::Asked;
                } else if stop && a.session.suspend(ms, send) {
                    a.mode = Mode::Rest;
                }
            });
        }
        Some(heard)
    }
}
