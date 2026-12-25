//! The buttons and the volume of headphones (AVRCP 1.6, over AVCTP 1.4):
//! their play, pause and song keys come to arcane, which says whether
//! something plays; and the volume is one, on both sides, with those that
//! have an absolute one.

use super::{be16, bytes, Packet};

/// The profile's number, before each message.
const PROFILE: [u8; 2] = [0x11, 0x0E];
/// Who gave the messages below their form: the Bluetooth SIG.
const SIG: [u8; 3] = [0x00, 0x19, 0x58];
/// The panel: what has buttons.
const PANEL: u8 = 0x48;
/// How long a volume may wait for its answer, and how often it changes.
const ANSWER_MS: u64 = 2_000;
const VOLUME_MS: u64 = 50;

// What is wanted of a command, and what an answer says.
const CONTROL: u8 = 0;
const STATUS: u8 = 1;
const NOTIFY: u8 = 3;
const NOT_THERE: u8 = 8;
const ACCEPTED: u8 = 9;
const REJECTED: u8 = 10;
const STABLE: u8 = 12;
const CHANGED: u8 = 13;
const INTERIM: u8 = 15;

const VENDOR: u8 = 0x00;
const UNIT: u8 = 0x30;
const SUBUNIT: u8 = 0x31;
const PASS: u8 = 0x7C;

const CAPABILITIES: u8 = 0x10;
const ATTRIBUTES: u8 = 0x20;
const PLAY_STATUS: u8 = 0x30;
const REGISTER: u8 = 0x31;
const SET_VOLUME: u8 = 0x50;

const EVENT_STATUS: u8 = 1;
const EVENT_VOLUME: u8 = 13;

/// What the headphones say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// A button: its scancode after E0, as media keyboards have it.
    Key(u8),
    /// Their volume, in percent.
    Volume(u8),
}

type Send<'a> = &'a mut dyn FnMut(&[u8]);

#[derive(Default)]
pub struct Remote {
    label: u8,
    /// Their volume, once they said that arcane may set it.
    pub volume: Option<u8>,
    /// The volume sent last, with its label, that has no answer yet; and
    /// when it was sent.
    setting: Option<u8>,
    sent: u64,
    /// The label they will tell of their volume with, and the one arcane
    /// tells of what plays with.
    watch: Option<u8>,
    watched: Option<u8>,
    playing: bool,
}

/// 0 to 127 there, percent here: each percent comes back as itself.
fn far(percent: u8) -> u8 {
    ((percent.min(100) as u32 * 127 + 50) / 100) as u8
}

fn near(volume: u8) -> u8 {
    (((volume & 0x7F) as u32 * 100 + 63) / 127) as u8
}

fn scancode(button: u8) -> Option<u8> {
    Some(match button & 0x7F {
        0x41 => 0x30, // volume up, down, mute
        0x42 => 0x2E,
        0x43 => 0x20,
        0x44 | 0x46 => 0x22, // play, pause: one key
        0x45 => 0x24,        // stop
        0x4B => 0x19,        // next, previous
        0x4C => 0x10,
        _ => return None,
    })
}

fn say(send: Send, label: u8, answer: bool, parts: &[&[u8]]) {
    let mut p = Packet::<48>::of(&[&[label << 4 | (answer as u8) << 1], &PROFILE]);
    parts.iter().for_each(|b| p.put(b));
    send(&p);
}

/// One of the SIG's own messages.
fn own(send: Send, label: u8, answer: bool, kind: u8, pdu: u8, data: &[u8]) {
    say(send, label, answer, &[&[kind, PANEL, VENDOR], &SIG, &[pdu, 0, 0, data.len() as u8], data]);
}

impl Remote {
    fn next(&mut self) -> u8 {
        self.label = (self.label + 1) & 0xF;
        self.label
    }

    /// The channel is open: can their volume be set?
    pub fn open(&mut self, send: Send) {
        *self = Remote { playing: self.playing, ..Remote::default() };
        let label = self.next();
        own(send, label, false, STATUS, CAPABILITIES, &[3]);
    }

    fn listen(&mut self, send: Send) {
        let label = self.next();
        self.watch = Some(label);
        own(send, label, false, NOTIFY, REGISTER, &[EVENT_VOLUME, 0, 0, 0, 0]);
    }

    /// Something plays now, or not any more.
    pub fn plays(&mut self, playing: bool, send: Send) {
        if self.playing != playing {
            self.playing = playing;
            if let Some(label) = self.watched.take() {
                own(send, label, true, CHANGED, REGISTER, &[EVENT_STATUS, self.status()]);
            }
        }
    }

    fn status(&self) -> u8 {
        if self.playing { 1 } else { 2 }
    }

    /// The volume is `percent` now: they are told, if it is not theirs.
    pub fn set(&mut self, percent: u8, now: u64, send: Send) {
        let since = now.saturating_sub(self.sent);
        if self.volume.is_none_or(|v| v == percent) || since < VOLUME_MS || self.setting.is_some() && since < ANSWER_MS {
            return;
        }
        let label = self.next();
        (self.volume, self.setting, self.sent) = (Some(percent), Some(label), now);
        own(send, label, false, CONTROL, SET_VOLUME, &[far(percent)]);
    }

    /// Message `p` of the headphones.
    pub fn receive(&mut self, p: &[u8], send: Send) -> Option<Said> {
        let ([head, a, b], Some(rest)) = (bytes(p, 0)?, p.get(3..)) else { return None };
        // Whole ones only: none that arcane has a use for is longer.
        if head & 0x0C != 0 {
            return None;
        }
        let (label, answer) = (head >> 4, head & 2 != 0);
        if [a, b] != PROFILE {
            if !answer {
                // "No such profile".
                send(&[label << 4 | 3, a, b]);
            }
            return None;
        }
        let [kind, unit, op, data @ ..] = rest else { return None };
        let own_ = (*op == VENDOR && data.starts_with(&SIG)).then_some(()).and_then(|()| Some((*data.get(3)?, data.get(7..7 + be16(data, 5)? as usize)?)));
        if answer {
            let (pdu, d) = own_?;
            return self.answered(label, kind & 0xF, pdu, d, send);
        }
        match (*op, own_) {
            (PASS, _) if *unit == PANEL && !data.is_empty() => {
                let key = scancode(data[0]);
                say(send, label, true, &[&[if key.is_some() { ACCEPTED } else { NOT_THERE }, PANEL, PASS, data[0], 0]]);
                // The key goes down and up at once: one lost link never holds
                // it. The upper bit says that it was let go.
                return key.filter(|_| data[0] & 0x80 == 0).map(Said::Key);
            }
            (UNIT, _) => say(send, label, true, &[&[STABLE, *unit, UNIT, 7, PANEL], &SIG]),
            (SUBUNIT, _) => say(send, label, true, &[&[STABLE, *unit, SUBUNIT, 7, PANEL, 0xFF, 0xFF, 0xFF]]),
            (VENDOR, Some((pdu, d))) => {
                let mut own = |kind, data: &[u8]| own(send, label, true, kind, pdu, data);
                match (pdu, d) {
                    (CAPABILITIES, [2, ..]) => own(STABLE, &[2, 1, SIG[0], SIG[1], SIG[2]]),
                    (CAPABILITIES, [3, ..]) => own(STABLE, &[3, 1, EVENT_STATUS]),
                    // The title, which is not known, in UTF-8.
                    (ATTRIBUTES, _) => own(STABLE, &[1, 0, 0, 0, 1, 0, 106, 0, 0]),
                    (PLAY_STATUS, _) => own(STABLE, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, self.status()]),
                    (REGISTER, [EVENT_STATUS, ..]) => {
                        self.watched = Some(label);
                        own(INTERIM, &[EVENT_STATUS, self.status()]);
                    }
                    // A bad parameter; a message that is not known.
                    (CAPABILITIES | REGISTER, _) => own(REJECTED, &[1]),
                    _ => own(REJECTED, &[0]),
                }
            }
            _ => say(send, label, true, &[&[NOT_THERE, *unit, *op], &data[..data.len().min(8)]]),
        }
        None
    }

    fn answered(&mut self, label: u8, kind: u8, pdu: u8, d: &[u8], send: Send) -> Option<Said> {
        match (pdu, kind, d) {
            (CAPABILITIES, STABLE, [3, n, events @ ..]) if self.watch.is_none() => {
                if events.iter().take(*n as usize).any(|&e| e == EVENT_VOLUME) {
                    self.listen(send);
                }
                None
            }
            (REGISTER, INTERIM | CHANGED, &[EVENT_VOLUME, v, ..]) if self.watch == Some(label) => {
                if kind == CHANGED {
                    self.listen(send);
                }
                // It may be from before the one just sent.
                if self.setting.is_some() {
                    return None;
                }
                self.volume = Some(near(v));
                self.volume.map(Said::Volume)
            }
            (SET_VOLUME, ..) => {
                self.setting.take_if(|l| *l == label);
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tell(r: &mut Remote, p: &[u8]) -> (Vec<Vec<u8>>, Option<Said>) {
        let mut out = vec![];
        let said = r.receive(p, &mut |p| out.push(p.to_vec()));
        (out, said)
    }

    #[test]
    fn a_percent_comes_back() {
        for p in 0..=100 {
            assert_eq!(near(far(p)), p);
        }
        assert_eq!((far(100), far(255), near(127), near(255), near(0)), (127, 127, 100, 100, 0));
    }

    #[test]
    fn buttons_and_what_plays() {
        let mut r = Remote::default();
        assert_eq!(tell(&mut r, &[0x10, 0x11, 0x0E, 0, 0x48, 0x7C, 0x46, 0]), (vec![vec![0x12, 0x11, 0x0E, 9, 0x48, 0x7C, 0x46, 0]], Some(Said::Key(0x22))));
        assert_eq!(tell(&mut r, &[0x20, 0x11, 0x0E, 0, 0x48, 0x7C, 0xC6, 0]), (vec![vec![0x22, 0x11, 0x0E, 9, 0x48, 0x7C, 0xC6, 0]], None));
        // A key arcane does not have; another profile.
        assert_eq!(tell(&mut r, &[0x20, 0x11, 0x0E, 0, 0x48, 0x7C, 0x71, 0]).0[0][3], 8);
        assert_eq!(tell(&mut r, &[0x20, 0x11, 0x0B, 0, 0x48, 0x7C, 0x44, 0]), (vec![vec![0x23, 0x11, 0x0B]], None));
        let ask = |pdu: u8, d: &[u8]| [&[0x30, 0x11, 0x0E, 1, 0x48, 0, 0, 0x19, 0x58, pdu, 0, 0, d.len() as u8][..], d].concat();
        assert_eq!(tell(&mut r, &ask(0x10, &[3])).0[0][3..], [12, 0x48, 0, 0, 0x19, 0x58, 0x10, 0, 0, 3, 3, 1, 1]);
        assert_eq!(tell(&mut r, &ask(0x31, &[1, 0, 0, 0, 0])).0[0][3..], [15, 0x48, 0, 0, 0x19, 0x58, 0x31, 0, 0, 2, 1, 2]);
        assert_eq!(tell(&mut r, &ask(0x31, &[2, 0, 0, 0, 0])).0[0][3], 10);
        assert_eq!(tell(&mut r, &ask(0x77, &[])).0[0][3], 10);
        let mut out = vec![];
        for on in [true, true, false] {
            r.plays(on, &mut |p| out.push(p.to_vec()));
        }
        assert_eq!(out, [[0x32, 0x11, 0x0E, 13, 0x48, 0, 0, 0x19, 0x58, 0x31, 0, 0, 2, 1, 1]]);
    }

    #[test]
    fn one_volume_for_both() {
        let mut r = Remote::default();
        let mut out = vec![];
        r.set(50, 1000, &mut |_| panic!("not known if it may be"));
        r.open(&mut |p| out.push(p.to_vec()));
        assert_eq!(out[0], [0x10, 0x11, 0x0E, 1, 0x48, 0, 0, 0x19, 0x58, 0x10, 0, 0, 1, 3]);
        let say = |l: u8, kind: u8, pdu: u8, d: &[u8]| [&[l << 4 | 2, 0x11, 0x0E, kind, 0x48, 0, 0, 0x19, 0x58, pdu, 0, 0, d.len() as u8][..], d].concat();
        let (out, _) = tell(&mut r, &say(1, 12, 0x10, &[3, 2, 1, 13]));
        assert_eq!(out[0][..1], [0x20]);
        assert_eq!(out[0][9..], [0x31, 0, 0, 5, 13, 0, 0, 0, 0]);
        // Not with this label.
        assert_eq!(tell(&mut r, &say(3, 15, 0x31, &[13, 64])).1, None);
        assert_eq!(tell(&mut r, &say(2, 15, 0x31, &[13, 64])), (vec![], Some(Said::Volume(50))));
        assert_eq!(tell(&mut r, &say(2, 13, 0x31, &[13, 127])).1, Some(Said::Volume(100)));
        // It has that; then another; then not before the answer.
        r.set(100, 2000, &mut |_| panic!());
        r.set(30, 2000, &mut |p| assert_eq!((p[0], p[9], p[13]), (0x40, 0x50, 38)));
        r.set(31, 2100, &mut |_| panic!());
        tell(&mut r, &say(4, 9, 0x50, &[38]));
        let mut n = 0;
        r.set(31, 2101, &mut |_| n += 1);
        r.set(32, 2102, &mut |_| n += 1);
        r.set(32, 4102, &mut |_| n += 1);
        assert_eq!(n, 2);
    }

    #[test]
    fn nonsense() {
        let mut x = 1u32;
        let mut random = |n: u32| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (x >> 16) % n
        };
        let mut r = Remote::default();
        for _ in 0..200_000 {
            let mut p: Vec<u8> = (0..random(30)).map(|_| random(256) as u8).collect();
            let head = [random(256) as u8 & 0xF2, 0x11, 0x0E, random(16) as u8, 0x48, [0, 0x7C, 0x30, 0x31][random(4) as usize], 0, 0x19, 0x58,
                [0x10, 0x20, 0x30, 0x31, 0x50][random(5) as usize], 0, 0, random(20) as u8, 3, 1, 13];
            let n = p.len().min(head.len());
            p[..n].copy_from_slice(&head[..n]);
            tell(&mut r, &p);
        }
    }
}
