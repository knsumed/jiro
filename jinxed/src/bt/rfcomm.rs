//! A serial line in a channel (RFCOMM 1.2, after TS 07.10): the one that
//! headsets and arcane talk over in `hfp`. One line at a time, whoever asks
//! for it, with credits: each side sends as many frames as the other has
//! room for.

use super::Packet;

/// The number of arcane's line, for those who call.
pub const OURS: u8 = 3;
/// The longest frame arcane takes, and sends.
const FRAME: usize = 128;
/// Frames the device may send before it is given more credits.
const CREDITS: u8 = 7;
/// How long (ms) the device may take to answer.
const ANSWER_MS: u64 = 10_000;

const SABM: u8 = 0x2F;
const UA: u8 = 0x63;
const DM: u8 = 0x0F;
const DISC: u8 = 0x43;
const UIH: u8 = 0xEF;
/// Poll, or final; with data: credits come first.
const PF: u8 = 0x10;

/// What the two talk about on line 0: its kind, without who asks.
const PARAMETERS: u8 = 0x81;
const TEST: u8 = 0x21;
const FLOW_ON: u8 = 0xA1;
const FLOW_OFF: u8 = 0x61;
const STATUS: u8 = 0xE1;
const PORT: u8 = 0x91;
const LINE: u8 = 0x51;
const UNKNOWN: u8 = 0x11;
const ASKS: u8 = 2;

type Send<'a> = &'a mut dyn FnMut(&[u8]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    Open,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum State {
    /// They ask.
    #[default]
    Waits,
    /// Line 0 was asked for, then the line's parameters, then the line.
    Zero,
    Agrees,
    Asked,
    Open,
    Closed,
}

#[derive(Default)]
pub struct Line {
    /// Arcane opened the channel.
    first: bool,
    state: State,
    since: u64,
    /// The line: twice its number, and whose it is.
    dlci: u8,
    /// The most the device takes at once.
    size: usize,
    /// Frames it takes now, and those it may still send.
    may: u8,
    left: u8,
    credits: bool,
}

/// The check at the end of a frame: x^8 + x^2 + x + 1, the lowest bit first.
fn check(b: &[u8]) -> u8 {
    !b.iter().fold(0xFF, |c, b| (0..8).fold(c ^ b, |c: u8, _| c >> 1 ^ if c & 1 != 0 { 0xE0 } else { 0 }))
}

impl Line {
    /// The channel is open: `theirs` is the device's line, if arcane opened
    /// it.
    pub fn new(now: u64, theirs: Option<u8>, send: Send) -> Line {
        let mut l = Line { first: theirs.is_some(), since: now, dlci: theirs.unwrap_or(0) << 1, size: 32, ..Line::default() };
        if l.first {
            l.state = State::Zero;
            l.control(SABM, 0, true, send);
        }
        l
    }

    /// A frame with nothing in it; `asks`: it is no answer.
    fn control(&self, kind: u8, dlci: u8, asks: bool, send: Send) {
        let head = [dlci << 2 | ((asks == self.first) as u8) << 1 | 1, kind | PF, 1];
        send(&[head[0], head[1], head[2], check(&head)]);
    }

    /// `credits`: how many more the device may send.
    fn data(&self, dlci: u8, credits: Option<u8>, parts: &[&[u8]], send: Send) {
        let n: usize = parts.iter().map(|p| p.len()).sum();
        let head = [dlci << 2 | (self.first as u8) << 1 | 1, UIH | if credits.is_some() { PF } else { 0 }];
        let mut p = Packet::<{ FRAME + 8 }>::of(&[&head]);
        if n < 128 {
            p.put(&[(n as u8) << 1 | 1]);
        } else {
            p.put(&((n as u16) << 1).to_le_bytes());
        }
        credits.iter().for_each(|&c| p.put(&[c]));
        parts.iter().for_each(|b| p.put(b));
        p.put(&[check(&head)]);
        send(&p);
    }

    /// A word on line 0.
    fn word(&self, kind: u8, asks: bool, b: &[u8], send: Send) {
        self.data(0, None, &[&[kind | if asks { ASKS } else { 0 }, (b.len() as u8) << 1 | 1], b], send);
    }

    /// Sends `b` to the device. What it has no room for is lost: it asks
    /// again, or goes on without.
    pub fn write(&mut self, b: &[u8], send: Send) {
        for part in b.chunks(self.size.clamp(16, FRAME)) {
            if self.state != State::Open || self.credits && self.may == 0 {
                return;
            }
            self.may = self.may.saturating_sub(1);
            self.data(self.dlci, None, &[part], send);
        }
    }

    /// From the timer: nothing opens for ever.
    pub fn tick(&mut self, now: u64) -> Option<Did> {
        let late = !matches!(self.state, State::Open | State::Closed) && now.saturating_sub(self.since) > ANSWER_MS;
        late.then(|| {
            self.state = State::Closed;
            Did::Closed
        })
    }

    fn opened(&mut self, send: Send) -> Option<Did> {
        self.state = State::Open;
        self.left = CREDITS;
        // Ready to send and to receive.
        self.word(STATUS, true, &[self.dlci << 2 | 3, 0x8D], send);
        Some(Did::Open)
    }

    /// Frame `p` of the device: what is said on the line goes to `said`.
    pub fn receive(&mut self, p: &[u8], send: Send, said: &mut dyn FnMut(&[u8])) -> Option<Did> {
        let (&[address, control, n], n2) = (p.first_chunk::<3>()?, p.get(3));
        let (n, at) = if n & 1 != 0 { ((n >> 1) as usize, 3) } else { ((n >> 1) as usize | (*n2? as usize) << 7, 4) };
        let (dlci, kind) = (address >> 2, control & !PF);
        let more = kind == UIH && control & PF != 0;
        let info = p.get(at + more as usize..at + more as usize + n)?;
        let &sum = p.get(at + more as usize + n)?;
        if check(&p[..if kind == UIH { 2 } else { at }]) != sum {
            return None;
        }
        match (kind, dlci) {
            (SABM, 0) => self.control(UA, 0, false, send),
            (SABM, _) if dlci >> 1 == OURS && matches!(self.state, State::Waits) => {
                self.dlci = dlci;
                self.control(UA, dlci, false, send);
                return self.opened(send);
            }
            // Said again: the answer was lost.
            (SABM, _) if dlci == self.dlci && self.state == State::Open => self.control(UA, dlci, false, send),
            (SABM, _) => self.control(DM, dlci, false, send),
            (UA, 0) if self.state == State::Zero => {
                self.state = State::Agrees;
                let size = (FRAME as u16).to_le_bytes();
                self.word(PARAMETERS, true, &[self.dlci, 0xF0, 7, 0, size[0], size[1], 0, CREDITS], send);
            }
            (UA, _) if self.state == State::Asked && dlci == self.dlci => return self.opened(send),
            (DISC, _) if dlci == 0 || dlci == self.dlci => {
                self.control(UA, dlci, false, send);
                self.state = State::Closed;
                return Some(Did::Closed);
            }
            (DM, _) if dlci == 0 || dlci == self.dlci => {
                self.state = State::Closed;
                return Some(Did::Closed);
            }
            (UIH, 0) => self.words(info, send),
            (UIH, _) if dlci == self.dlci && self.state == State::Open => {
                if more {
                    self.may = self.may.saturating_add(p[at]);
                }
                if !info.is_empty() {
                    said(info);
                    self.left = self.left.saturating_sub(1);
                    if self.credits && self.left < CREDITS / 2 + 1 {
                        self.data(self.dlci, Some(CREDITS - self.left), &[], send);
                        self.left = CREDITS;
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn words(&mut self, b: &[u8], send: Send) {
        let (Some(&[kind, n]), Some(rest)) = (b.first_chunk::<2>(), b.get(2..)) else { return };
        let Some(v) = rest.get(..(n >> 1) as usize).filter(|_| n & 1 != 0) else { return };
        let asks = kind & ASKS != 0;
        match (kind & !ASKS, v) {
            (PARAMETERS, &[dlci, flow, prio, _, a, b, _, credits]) => {
                let size = u16::from_le_bytes([a, b]);
                let mine = !asks && self.state == State::Agrees && dlci == self.dlci;
                if !mine && !(asks && self.state == State::Waits) {
                    return;
                }
                self.size = (size as usize).min(FRAME);
                self.credits = matches!(flow >> 4, 0xF | 0xE);
                self.may = if self.credits { credits & 7 } else { 0 };
                if mine {
                    self.state = State::Asked;
                    self.control(SABM, dlci, true, send);
                } else {
                    let size = (self.size as u16).to_le_bytes();
                    let flow = if self.credits { 0xE0 } else { 0 };
                    self.word(PARAMETERS, false, &[dlci, flow, prio, 0, size[0], size[1], 0, if self.credits { CREDITS } else { 0 }], send);
                }
            }
            (TEST | FLOW_ON | FLOW_OFF | STATUS | LINE | PORT, _) if asks && v.len() <= 32 => {
                // A question of the port's settings: those every port has.
                let v: &[u8] = if let (PORT, &[dlci]) = (kind & !ASKS, v) { &[dlci, 3, 3, 0, 0, 0x11, 0x13, 0] } else { v };
                self.word(kind & !ASKS, false, v, send);
            }
            (TEST | FLOW_ON | FLOW_OFF | STATUS | LINE | PORT | UNKNOWN, _) => {}
            _ if asks => self.word(UNKNOWN, false, &[kind], send),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Frames = Vec<Vec<u8>>;

    #[test]
    fn a_line_from_either_side() {
        // The frames the specification's check gives.
        let mut out: Frames = vec![];
        let mut us = Line::new(0, Some(5), &mut |p| out.push(p.to_vec()));
        assert_eq!(out, [[0x03, 0x3F, 0x01, 0x1C]]);
        // Both sides are ours: the other has the line it is asked for.
        let mut them = Line::new(0, None, &mut |_| panic!());
        let (mut a, mut b): (Frames, Frames) = (out, vec![]);
        let (mut heard, mut opened) = ((vec![], vec![]), 0);
        for round in 0..40 {
            for p in std::mem::take(&mut a) {
                // It asks for line 5; to them it is their own.
                let mut p = p.clone();
                let swap = |v: u8| if v == 10 { OURS << 1 } else { v };
                if p[0] >> 2 != 0 {
                    p[0] = p[0] & 3 | swap(p[0] >> 2) << 2;
                } else if p.len() > 6 && p[3] == PARAMETERS | ASKS {
                    p[5] = swap(p[5]);
                }
                let n = p.len() - 1;
                p[n] = check(&p[..if p[1] & !PF == UIH { 2 } else { 3 }]);
                opened += (them.receive(&p, &mut |p| b.push(p.to_vec()), &mut |s| heard.1.extend(s.to_vec())) == Some(Did::Open)) as u32;
            }
            for p in std::mem::take(&mut b) {
                let mut p = p.clone();
                if p[0] >> 2 != 0 {
                    p[0] = p[0] & 3 | 10 << 2;
                } else if p.len() > 6 && p[3] == PARAMETERS {
                    p[5] = 10;
                }
                let n = p.len() - 1;
                p[n] = check(&p[..if p[1] & !PF == UIH { 2 } else { 3 }]);
                opened += (us.receive(&p, &mut |p| a.push(p.to_vec()), &mut |s| heard.0.extend(s.to_vec())) == Some(Did::Open)) as u32;
            }
            if round >= 5 {
                us.write(&[round; 100], &mut |p| a.push(p.to_vec()));
                them.write(&[round; 150], &mut |p| b.push(p.to_vec()));
            }
        }
        assert_eq!((opened, us.size, us.credits, them.credits), (2, FRAME, true, true));
        // Nothing was lost: credits came in time.
        assert!(heard.1.len() >= 34 * 100 && heard.0.len() >= 34 * 150, "{} {}", heard.0.len(), heard.1.len());
        assert_eq!(us.receive(&[10 << 2 | 1, DISC | PF, 1, check(&[10 << 2 | 1, DISC | PF, 1])], &mut |_| {}, &mut |_| {}), Some(Did::Closed));
        assert_eq!(Line::new(0, Some(1), &mut |_| {}).tick(10_001), Some(Did::Closed));
    }

    #[test]
    fn nonsense_ends() {
        let mut x = 1u32;
        let mut random = || {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            x >> 16
        };
        let mut l = Line::new(0, None, &mut |_| {});
        for i in 0..60_000 {
            let mut p: Vec<u8> = (0..random() % 40).map(|_| random() as u8).collect();
            if p.len() > 3 {
                p[0] = [1, 3, OURS << 3 | 3, OURS << 3 | 1][random() as usize % 4];
                p[1] = [SABM, UA, DM, DISC, UIH, UIH | PF, UIH, UIH][random() as usize % 8];
                p[2] = (p.len() as u8 - 4) << 1 | 1;
                let n = p.len() - 1;
                p[n] = check(&p[..if p[1] & !PF == UIH { 2 } else { 3 }]);
            }
            let mut sent = 0;
            l.receive(&p, &mut |_| sent += 1, &mut |_| {});
            assert!(sent <= 2);
            if i % 50 == 0 {
                l = Line::new(0, (random() % 2 == 0).then_some(1), &mut |_| {});
            }
        }
    }
}
