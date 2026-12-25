//! How a stream of sound is agreed on with headphones (AVDTP 1.3, with the
//! codec's part of A2DP 1.3): arcane has one stream to give, in SBC.
//! Either side may ask first; headphones that were there before often do.
//! Signals are short on both sides, so none is ever cut in pieces: a device
//! that cuts one is not answered, and given up in time.

use super::sbc::{Format, Mode};
use super::{be16, Packet};

/// The number of arcane's stream.
const OURS: u8 = 1;
/// Theirs that are looked at.
const SINKS: usize = 8;
const ANSWER_MS: u64 = 5_000;
/// An agreed stream may take so long to get its channel.
const CHANNEL_MS: u64 = 10_000;
/// Headphones that called may take so long to begin.
const THEIR_TURN_MS: u64 = 2_000;
const TRIES: u8 = 4;

const DISCOVER: u8 = 1;
const CAPABILITIES: u8 = 2;
const CONFIGURE: u8 = 3;
const CONFIGURATION: u8 = 4;
const RECONFIGURE: u8 = 5;
const OPEN: u8 = 6;
const START: u8 = 7;
const CLOSE: u8 = 8;
const SUSPEND: u8 = 9;
const ABORT: u8 = 10;
const SECURITY: u8 = 11;
const ALL_CAPABILITIES: u8 = 12;
const DELAY: u8 = 13;

/// Kinds of message.
const COMMAND: u8 = 0;
const UNKNOWN: u8 = 1;
const ACCEPT: u8 = 2;
const REJECT: u8 = 3;

/// Why something is refused.
const BAD_LENGTH: u8 = 0x11;
const BAD_STREAM: u8 = 0x12;
const IN_USE: u8 = 0x13;
const NOT_SUPPORTED: u8 = 0x19;
const NOT_THIS: u8 = 0x29;
const BAD_STATE: u8 = 0x31;

/// What a stream can be made of: its transport, SBC (44.1 and 48 kHz; mono,
/// stereo and joint; any blocks; 8 bands by loudness; 2 to 53 bits), and
/// that the headphones may say how late they are.
const OFFER: [u8; 12] = [1, 0, 7, 6, 0, 0, 0x3B, 0xF5, 2, 53, 8, 0];

/// SBC as both sides will have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    /// The bits of a block may go down to, and up to.
    pub low: u8,
    pub high: u8,
}

impl Config {
    fn new(format: Format, low: u8, high: u8) -> Option<Config> {
        // A2DP's "high quality" (table 4.7).
        let best = match (format.mode, format.rate) {
            (Mode::Mono, 48_000) => 29,
            (Mode::Mono, _) => 31,
            (_, 48_000) => 51,
            _ => 53,
        };
        let (low, high) = (low.max(2), high.min(best));
        (low <= high).then_some(Config { format, low, high })
    }

    /// The best of what a device can do.
    fn best(can: [u8; 4]) -> Option<Config> {
        let first = |b: u8, of: &[u8]| of.iter().copied().find(|bit| b & bit != 0);
        // 48 kHz is what the mixer gives.
        let a = first(can[0], &[0x10, 0x20])? | first(can[0], &[1, 2, 8])?;
        let b = first(can[1], &[0x10, 0x20, 0x40, 0x80])? | can[1] & 5;
        Config::exact([a, b, can[2], can[3]])
    }

    /// Exactly one of each choice.
    fn exact([a, b, low, high]: [u8; 4]) -> Option<Config> {
        let rate = match a & 0xF0 {
            0x10 => 48_000,
            0x20 => 44_100,
            _ => return None,
        };
        let mode = match a & 0x0F {
            8 => Mode::Mono,
            2 => Mode::Stereo,
            1 => Mode::Joint,
            _ => return None,
        };
        let blocks = match b & 0xF0 {
            0x10 => 16,
            0x20 => 12,
            0x40 => 8,
            0x80 => 4,
            _ => return None,
        };
        Config::new(Format { rate, mode, blocks }, low, high).filter(|_| b & 0x0F == 5)
    }

    fn bytes(&self) -> [u8; 4] {
        let rate = if self.format.rate == 48_000 { 0x10 } else { 0x20 };
        let mode = match self.format.mode {
            Mode::Mono => 8,
            Mode::Stereo => 2,
            Mode::Joint => 1,
        };
        [rate | mode, 0x10 << (4 - self.format.blocks / 4) | 5, self.low, self.high]
    }
}

/// The services in `b`: (kind, what it says) each; None at one cut short.
fn services(mut b: &[u8]) -> impl Iterator<Item = Option<(u8, &[u8])>> {
    core::iter::from_fn(move || {
        if b.is_empty() {
            return None;
        }
        let one = b.get(1).and_then(|&n| Some((b[0], b.get(2..2 + n as usize)?)));
        b = one.map_or(&[], |(_, v)| &b[2 + v.len()..]);
        Some(one)
    })
}

/// The configuration a device chose; or which service is wrong, and why.
fn chosen(b: &[u8]) -> Result<Config, [u8; 2]> {
    let mut config = None;
    for s in services(b) {
        match s.ok_or([0, BAD_LENGTH])? {
            (1 | 8, []) => {}
            (7, &[0, 0, a, b, c, d]) => config = Some(Config::exact([a, b, c, d]).ok_or([7, NOT_THIS])?),
            (kind, _) => return Err([kind, NOT_THIS]),
        }
    }
    config.ok_or([7, NOT_THIS])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Idle,
    Configured,
    /// Ready: nothing plays.
    Open,
    Streaming,
}

/// What came of a signal, or of time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    /// The stream may have its channel, which arcane asks for.
    Connect,
    Started,
    /// It does not play; `true`: the headphones wanted it so.
    Stopped(bool),
    /// The stream is no more; another may come.
    Closed,
    /// Nothing can be agreed on.
    Failed,
}

type Send<'a> = &'a mut dyn FnMut(&[u8]);

#[derive(Default)]
pub struct Session {
    pub state: State,
    pub config: Option<Config>,
    /// The stream's channel is open.
    pub media: bool,
    /// How late the headphones say they are, in 0.1 ms.
    pub delay: u16,
    /// The command that waits for its answer, and since when.
    asked: Option<(u8, u64)>,
    label: u8,
    /// Their streams not looked at yet, the last one first; and the one.
    sinks: [u8; SINKS],
    left: usize,
    theirs: u8,
    /// When arcane begins, if they do not.
    begin: u64,
    /// Since when it waits for its channel.
    alone: Option<u64>,
    tries: u8,
}

fn say(send: Send, label: u8, kind: u8, signal: u8, parts: &[&[u8]]) {
    let mut p = Packet::<40>::of(&[&[label << 4 | kind, signal]]);
    parts.iter().for_each(|b| p.put(b));
    send(&p);
}

impl Session {
    /// The channel for signals is open.
    pub fn new(now: u64, by_them: bool) -> Session {
        Session { begin: now + if by_them { THEIR_TURN_MS } else { 0 }, ..Session::default() }
    }

    fn ask(&mut self, signal: u8, parts: &[&[u8]], now: u64, send: Send) {
        self.label = (self.label + 1) & 0xF;
        self.asked = Some((signal, now));
        say(send, self.label, COMMAND, signal, parts);
    }

    /// The stream is gone: all from the start, in a while.
    pub fn closed(&mut self, now: u64) {
        *self = Session { label: self.label, tries: self.tries, begin: now + THEIR_TURN_MS, ..Session::default() };
    }

    /// Asks for the sound to go. False if this is not the time.
    pub fn start(&mut self, now: u64, send: Send) -> bool {
        self.turn(State::Open, START, now, send)
    }

    pub fn suspend(&mut self, now: u64, send: Send) -> bool {
        self.turn(State::Streaming, SUSPEND, now, send)
    }

    fn turn(&mut self, from: State, signal: u8, now: u64, send: Send) -> bool {
        let can = self.state == from && self.media && self.asked.is_none();
        if can {
            self.ask(signal, &[&[self.theirs << 2]], now, send);
        }
        can
    }

    /// From the timer.
    pub fn tick(&mut self, now: u64, send: Send) -> Option<Did> {
        if let Some((_, since)) = self.asked {
            return (now.saturating_sub(since) > ANSWER_MS).then_some(Did::Failed);
        }
        if self.state != State::Idle {
            let alone = *self.alone.get_or_insert(now);
            if self.media {
                self.alone = None;
            }
            if self.media || now.saturating_sub(alone) <= CHANNEL_MS {
                return None;
            }
            // An answer was lost, or they are lost: given up on both sides,
            // and begun anew.
            self.tries += 1;
            if self.tries > TRIES {
                return Some(Did::Failed);
            }
            self.label = (self.label + 1) & 0xF;
            say(send, self.label, COMMAND, ABORT, &[&[self.theirs << 2]]);
            self.closed(now);
            return Some(Did::Closed);
        }
        if now < self.begin {
            return None;
        }
        self.tries += 1;
        if self.tries > TRIES {
            return Some(Did::Failed);
        }
        self.ask(DISCOVER, &[], now, send);
        None
    }

    /// Message `p` of the headphones.
    pub fn receive(&mut self, p: &[u8], now: u64, send: Send) -> Option<Did> {
        let [head, signal, data @ ..] = p else { return None };
        let (label, whole, kind, signal) = (head >> 4, head >> 2 & 3 == 0, head & 3, signal & 0x3F);
        if !whole {
            return None;
        }
        if kind == COMMAND {
            return self.command(label, signal, data, now, send);
        }
        self.asked.take_if(|a| a.0 == signal && self.label == label)?;
        if kind == ACCEPT { self.accepted(signal, data, now, send) } else { self.refused(signal, now, send) }
    }

    /// The next of their streams is asked what it can do.
    fn next_sink(&mut self, now: u64, send: Send) -> Option<Did> {
        if self.left == 0 {
            return Some(Did::Failed);
        }
        self.left -= 1;
        self.theirs = self.sinks[self.left];
        self.ask(ALL_CAPABILITIES, &[&[self.theirs << 2]], now, send);
        None
    }

    fn accepted(&mut self, signal: u8, d: &[u8], now: u64, send: Send) -> Option<Did> {
        match signal {
            DISCOVER => {
                self.left = 0;
                for s in d.chunks_exact(2) {
                    // Sound, to a sink, that nobody has now.
                    if s[1] >> 3 == 1 && s[0] & 2 == 0 && s[0] >> 2 != 0 && self.left < SINKS {
                        self.sinks[self.left] = s[0] >> 2;
                        self.left += 1;
                    }
                }
                self.sinks[..self.left].reverse();
                self.next_sink(now, send)
            }
            CAPABILITIES | ALL_CAPABILITIES => {
                let mut late = false;
                let mut sbc = None;
                for (kind, v) in services(d).flatten() {
                    match (kind, v) {
                        (7, &[0, 0, a, b, c, d]) => sbc = Config::best([a, b, c, d]),
                        (8, _) => late = true,
                        _ => {}
                    }
                }
                let Some(c) = sbc else { return self.next_sink(now, send) };
                self.config = Some(c);
                let head = [self.theirs << 2, OURS << 2, 1, 0, 7, 6, 0, 0];
                self.ask(CONFIGURE, &[&head, &c.bytes(), if late { &[8, 0] } else { &[] }], now, send);
                None
            }
            CONFIGURE => {
                self.state = State::Configured;
                self.ask(OPEN, &[&[self.theirs << 2]], now, send);
                None
            }
            OPEN if self.state == State::Configured => {
                self.state = State::Open;
                Some(Did::Connect)
            }
            START if self.state == State::Open => Some(self.started()),
            SUSPEND if self.state == State::Streaming => {
                self.state = State::Open;
                Some(Did::Stopped(false))
            }
            _ => None,
        }
    }

    fn started(&mut self) -> Did {
        (self.state, self.tries) = (State::Streaming, 0);
        Did::Started
    }

    fn refused(&mut self, signal: u8, now: u64, send: Send) -> Option<Did> {
        match signal {
            // One from before delay reports.
            ALL_CAPABILITIES => {
                self.ask(CAPABILITIES, &[&[self.theirs << 2]], now, send);
                None
            }
            CAPABILITIES => self.next_sink(now, send),
            // They may be configuring it themselves.
            CONFIGURE | DISCOVER => {
                self.closed(now);
                None
            }
            // Not now: as if they had stopped it.
            START if self.state == State::Open => Some(Did::Stopped(true)),
            START => None,
            _ => Some(Did::Failed),
        }
    }

    fn command(&mut self, label: u8, signal: u8, d: &[u8], now: u64, send: Send) -> Option<Did> {
        // Most name the stream first.
        let ours = d.first() == Some(&(OURS << 2));
        let mut answer = |kind: u8, parts: &[&[u8]]| say(send, label, kind, signal, parts);
        let wrong = if ours { BAD_STATE } else { BAD_STREAM };
        match signal {
            DISCOVER => answer(ACCEPT, &[&[OURS << 2 | ((self.state != State::Idle) as u8) << 1, 0]]),
            CAPABILITIES if ours => answer(ACCEPT, &[&OFFER[..10]]),
            ALL_CAPABILITIES if ours => answer(ACCEPT, &[&OFFER]),
            CONFIGURE => {
                if !ours || d.len() < 2 {
                    answer(REJECT, &[&[0, BAD_STREAM]]);
                } else if self.state != State::Idle || self.asked.is_some_and(|a| a.0 == CONFIGURE) {
                    answer(REJECT, &[&[0, IN_USE]]);
                } else {
                    match chosen(&d[2..]) {
                        Ok(c) => {
                            // What was being asked for is not wanted any more.
                            (self.config, self.theirs, self.state, self.asked) = (Some(c), d[1] >> 2, State::Configured, None);
                            answer(ACCEPT, &[]);
                        }
                        Err(why) => answer(REJECT, &[&why]),
                    }
                }
            }
            CONFIGURATION => match self.config.filter(|_| ours && self.state != State::Idle) {
                Some(c) => answer(ACCEPT, &[&OFFER[..6], &c.bytes()]),
                None => answer(REJECT, &[&[wrong]]),
            },
            RECONFIGURE => match chosen(d.get(1..).unwrap_or(&[])) {
                Ok(c) if ours && self.state == State::Open => {
                    self.config = Some(c);
                    answer(ACCEPT, &[]);
                }
                Ok(_) => answer(REJECT, &[&[0, wrong]]),
                Err(why) => answer(REJECT, &[&why]),
            },
            OPEN if ours && self.state == State::Configured => {
                self.state = State::Open;
                answer(ACCEPT, &[]);
            }
            START if ours && d.len() == 1 && self.state == State::Open && self.media => {
                answer(ACCEPT, &[]);
                return Some(self.started());
            }
            START | SUSPEND if !(ours && d.len() == 1 && signal == SUSPEND && self.state == State::Streaming) => {
                answer(REJECT, &[&[d.first().map_or(0, |s| s & !3), wrong]]);
            }
            SUSPEND => {
                answer(ACCEPT, &[]);
                self.state = State::Open;
                return Some(Did::Stopped(true));
            }
            CLOSE if ours && matches!(self.state, State::Open | State::Streaming) => {
                answer(ACCEPT, &[]);
                self.closed(now);
                return Some(Did::Closed);
            }
            ABORT => {
                // One for a stream that is none is not answered at all.
                if ours {
                    answer(ACCEPT, &[]);
                    self.closed(now);
                    return Some(Did::Closed);
                }
            }
            DELAY if ours && self.state != State::Idle => match be16(d, 1) {
                Some(late) => {
                    self.delay = late;
                    answer(ACCEPT, &[]);
                }
                None => answer(REJECT, &[&[BAD_LENGTH]]),
            },
            SECURITY => answer(REJECT, &[&[NOT_SUPPORTED]]),
            CAPABILITIES | ALL_CAPABILITIES | OPEN | CLOSE | DELAY => answer(REJECT, &[&[wrong]]),
            _ => answer(UNKNOWN, &[]),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: [u8; 10] = [1, 0, 7, 6, 0, 0, 0x11, 0x15, 2, 51];

    /// What the session says to `p`, and what came of it.
    fn tell(s: &mut Session, now: u64, p: &[u8]) -> (Vec<Vec<u8>>, Option<Did>) {
        let mut out = vec![];
        let did = s.receive(p, now, &mut |p| out.push(p.to_vec()));
        (out, did)
    }

    fn tick(s: &mut Session, now: u64) -> (Vec<Vec<u8>>, Option<Did>) {
        let mut out = vec![];
        let did = s.tick(now, &mut |p| out.push(p.to_vec()));
        (out, did)
    }

    #[test]
    fn arcane_asks() {
        let mut s = Session::new(100, false);
        assert_eq!(tick(&mut s, 100).0, [[0x10, 1]]);
        // A source, one in use, a video one, one for AAC, one for SBC.
        assert_eq!(tell(&mut s, 101, &[0x12, 1, 4, 0, 10, 8, 12, 0x18, 16, 8, 20, 8]).0, [[0x20, 12, 16]]);
        assert_eq!(tell(&mut s, 102, &[0x22, 12, 1, 0, 7, 8, 0, 2, 0x80, 1, 0x8C, 4, 0xE2, 0]).0, [[0x30, 12, 20]]);
        // It is from before that signal.
        assert_eq!(tell(&mut s, 103, &[0x31, 12]).0, [[0x40, 2, 20]]);
        let (out, _) = tell(&mut s, 104, &[0x42, 2, 1, 0, 7, 6, 0, 0, 0xFF, 0xFF, 2, 250, 4, 2, 2, 0]);
        assert_eq!(out, [[&[0x50, 3, 20, 4][..], &CONFIG].concat()]);
        assert_eq!(tell(&mut s, 105, &[0x52, 3]).0, [[0x60, 6, 20]]);
        assert_eq!(tell(&mut s, 106, &[0x62, 6]).1, Some(Did::Connect));
        assert!(!s.start(106, &mut |_| {}), "it has no channel");
        s.media = true;
        assert!(s.start(106, &mut |p| assert_eq!(p, [0x70, 7, 20])) && !s.start(106, &mut |_| {}));
        assert_eq!(tell(&mut s, 107, &[0x72, 7]).1, Some(Did::Started));
        // How late it is, and an answer to nothing.
        assert_eq!((tell(&mut s, 108, &[0x90, 13, 4, 5, 220]).0, s.delay), (vec![vec![0x92, 13]], 1500));
        assert_eq!(tell(&mut s, 108, &[0x72, 7]), (vec![], None));
        assert!(s.suspend(109, &mut |p| assert_eq!(p, [0x80, 9, 20])));
        assert_eq!((tell(&mut s, 110, &[0x82, 9]).1, s.state), (Some(Did::Stopped(false)), State::Open));
        assert!(s.start(111, &mut |_| {}));
        assert_eq!(tell(&mut s, 112, &[0x93, 7, 20, 0x31]).1, Some(Did::Stopped(true)));
    }

    #[test]
    fn headphones_ask() {
        let mut s = Session::new(0, true);
        assert_eq!(tick(&mut s, 1999), (vec![], None));
        assert_eq!(tell(&mut s, 1, &[0x10, 1]).0, [[0x12, 1, 4, 0]]);
        assert_eq!(tell(&mut s, 1, &[0x20, 2, 4]).0, [[&[0x22, 2][..], &OFFER[..10]].concat()]);
        assert_eq!(tell(&mut s, 1, &[0x20, 12, 4]).0, [[&[0x22, 12][..], &OFFER].concat()]);
        assert_eq!(tell(&mut s, 1, &[0x20, 2, 8]).0, [[0x23, 2, 0x12]]);
        // Two rates; a codec that was not offered; cut short; a lock.
        for (bad, why) in [
            (&[1, 0, 7, 6, 0, 0, 0x31, 0x15, 2, 53][..], [7, 0x29]),
            (&[1, 0, 7, 6, 0, 2, 0x11, 0x15, 2, 53], [7, 0x29]),
            (&[1, 0, 7, 6, 0, 0, 0x11], [0, 0x11]),
            (&[1, 0, 4, 2, 2, 0], [4, 0x29]),
            (&[1, 0], [7, 0x29]),
        ] {
            assert_eq!(tell(&mut s, 1, &[&[0x30, 3, 4, 12], bad].concat()).0, [[&[0x33, 3][..], &why].concat()]);
        }
        assert_eq!(tell(&mut s, 1, &[&[0x30, 3, 4, 12][..], &[1, 0, 7, 6, 0, 0, 0x22, 0x45, 2, 250, 8, 0]].concat()).0, [[0x32, 3]]);
        assert_eq!(s.config, Some(Config { format: Format { rate: 44_100, mode: Mode::Stereo, blocks: 8 }, low: 2, high: 53 }));
        assert_eq!(tell(&mut s, 1, &[0x30, 4, 4]).0, [[0x32, 4, 1, 0, 7, 6, 0, 0, 0x22, 0x45, 2, 53]]);
        assert_eq!(tell(&mut s, 1, &[&[0x30, 3, 4, 12][..], &CONFIG].concat()).0, [[0x33, 3, 0, 0x13]]);
        assert_eq!(tell(&mut s, 1, &[0x40, 6, 4]), (vec![vec![0x42, 6]], None));
        // No channel yet; then there is one.
        assert_eq!(tell(&mut s, 1, &[0x50, 7, 4]).0, [[0x53, 7, 4, 0x31]]);
        s.media = true;
        assert_eq!(tell(&mut s, 1, &[0x50, 7, 4]), (vec![vec![0x52, 7]], Some(Did::Started)));
        assert_eq!(tell(&mut s, 1, &[0x50, 9, 4]), (vec![vec![0x52, 9]], Some(Did::Stopped(true))));
        assert_eq!(tell(&mut s, 1, &[&[0x50, 5, 4][..], &CONFIG[2..]].concat()).0, [[0x52, 5]]);
        assert_eq!(s.config.unwrap().format.rate, 48_000);
        assert_eq!(tell(&mut s, 1, &[0x50, 0x3F]).0, [[0x51, 0x3F]]);
        assert_eq!(tell(&mut s, 1, &[0x50, 11, 4, 1, 2]).0, [[0x53, 11, 0x19]]);
        assert_eq!(tell(&mut s, 1, &[0x50, 10, 8]), (vec![], None));
        assert_eq!(tell(&mut s, 1, &[0x50, 8, 4]), (vec![vec![0x52, 8]], Some(Did::Closed)));
        assert_eq!((s.state, s.config), (State::Idle, None));
        // They went no further: arcane does.
        assert_eq!(tick(&mut s, 2001).0, [[0x10, 1]]);
        // And both at once: theirs is taken.
        assert_eq!(tell(&mut s, 2002, &[&[0x30, 3, 4, 12][..], &CONFIG].concat()).0, [[0x32, 3]]);
        assert_eq!(tell(&mut s, 2003, &[0x12, 1, 20, 8]), (vec![], None));
    }

    #[test]
    fn what_cannot_be_agreed_on() {
        // It says nothing.
        let mut s = Session::new(0, false);
        tick(&mut s, 0);
        assert_eq!((tick(&mut s, 5000).1, tick(&mut s, 5001).1), (None, Some(Did::Failed)));
        // It has no sink, or none for SBC.
        let mut s = Session::new(0, false);
        tick(&mut s, 0);
        assert_eq!(tell(&mut s, 0, &[0x12, 1, 4, 0]).1, Some(Did::Failed));
        let mut s = Session::new(0, false);
        tick(&mut s, 0);
        tell(&mut s, 0, &[0x12, 1, 4, 8]);
        assert_eq!(tell(&mut s, 0, &[0x22, 12, 7, 6, 0, 0, 0xC0, 0xFF, 2, 53]).1, Some(Did::Failed));
        // It agrees, and opens nothing.
        let mut s = Session::new(0, true);
        tell(&mut s, 1, &[&[0x30, 3, 4, 12][..], &CONFIG].concat());
        assert_eq!((tick(&mut s, 1).1, tick(&mut s, 10_001).1), (None, None));
        // Given up, and arcane begins; but not for ever.
        assert_eq!(tick(&mut s, 10_002), (vec![vec![0x10, 10, 12]], Some(Did::Closed)));
        assert_eq!(tick(&mut s, 12_002).0, [[0x20, 1]]);
        let mut now = 12_002;
        let ends = (0..TRIES).map(|_| {
            tell(&mut s, now, &[&[0x30, 3, 4, 12][..], &CONFIG].concat());
            tick(&mut s, now);
            now += 10_001;
            tick(&mut s, now).1
        });
        assert_eq!(ends.collect::<Vec<_>>(), [Some(Did::Closed), Some(Did::Closed), Some(Did::Failed), Some(Did::Failed)]);
        // It says no each time: not for ever.
        let mut s = Session::new(0, false);
        let mut now = 0;
        for _ in 0..TRIES {
            now += 3000;
            let (out, _) = tick(&mut s, now);
            assert_eq!(tell(&mut s, now, &[out[0][0] | 3, 1, 0x31]).1, None);
        }
        assert_eq!(tick(&mut s, now + 3000).1, Some(Did::Failed));
    }

    #[test]
    fn nonsense() {
        let mut x = 1u32;
        let mut random = |n: u32| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (x >> 16) % n
        };
        for _ in 0..2000 {
            let mut s = Session::new(0, false);
            for now in 0..100 {
                s.media = s.state == State::Open || s.state == State::Streaming;
                let mut p: Vec<u8> = (0..random(24)).map(|_| [4, 0, 1, 7, 6, 8, 0x11, 0x15, 20, random(256) as u8][random(10) as usize]).collect();
                if let Some(b) = p.get_mut(1) {
                    *b = random(15) as u8;
                }
                if let Some(b) = p.first_mut() {
                    *b = s.label << 4 | [0, 2, 3, random(16) as u8][random(4) as usize];
                }
                tell(&mut s, now * 100, &p);
                tick(&mut s, now * 100);
                s.start(now * 100, &mut |_| {});
                if let Some(c) = s.config {
                    assert!(2 <= c.low && c.low <= c.high && c.high <= 53);
                }
            }
        }
    }
}
