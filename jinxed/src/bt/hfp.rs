//! What headsets say on their serial line (Hands-Free Profile 1.8): arcane
//! is the phone, "audio gateway", which never rings. They need that much
//! before their microphone is heard. It is how they tell their battery too,
//! in the profile's way or in Apple's.

use core::fmt::Write;

use super::Packet;

/// The longest command that is understood.
const COMMAND: usize = 128;
/// What arcane can do: refuse calls, agree on a codec, hear of batteries.
const REFUSES: u32 = 1 << 5;
const CODECS: u32 = 1 << 9;
const INDICATORS: u32 = 1 << 10;
/// The same of a headset's.
const THEIR_CODECS: u32 = 1 << 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    /// It is ready for its microphone to be asked for.
    Ready,
    /// It takes the codec it was offered: mSBC (true), or CVSD.
    Codec(bool),
    /// It says how full its battery is, in percent.
    Battery(u8),
}

pub struct Gateway {
    line: [u8; COMMAND],
    n: usize,
    /// The adapter can carry mSBC.
    can: bool,
    features: u32,
    /// The headset knows mSBC.
    wide: bool,
    pub ready: bool,
    pub battery: Option<u8>,
}

type Send<'a> = &'a mut dyn FnMut(&[u8]);

fn number(s: &str) -> Option<u32> {
    s.trim().parse().ok()
}

impl Write for Packet<160> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.put(s.as_bytes());
        Ok(())
    }
}

fn say(send: Send, text: core::fmt::Arguments) {
    let mut p = Packet::<160>::default();
    let _ = write!(p, "\r\n{}\r\n", text);
    send(&p);
}

impl Gateway {
    /// `can`: the adapter can carry mSBC.
    pub fn new(can: bool) -> Gateway {
        Gateway { line: [0; COMMAND], n: 0, can, features: 0, wide: false, ready: false, battery: None }
    }

    /// Offers a codec: whether an answer is to be waited for. The headset
    /// that knows but one is not asked.
    pub fn offer(&self, wide: bool, send: Send) -> bool {
        let asks = self.can && self.features & THEIR_CODECS != 0;
        if asks {
            say(send, format_args!("+BCS: {}", 1 + wide as u8));
        }
        asks
    }

    /// Whether both know mSBC.
    pub fn wide(&self) -> bool {
        self.can && self.wide
    }

    /// `b` came on the line; `did` is told what came of it.
    pub fn receive(&mut self, b: &[u8], send: Send, did: &mut dyn FnMut(Did)) {
        for &c in b {
            if c != b'\r' {
                // One too long is an unknown one.
                if let Some(to) = self.line.get_mut(self.n).filter(|_| c >= b' ') {
                    *to = c;
                }
                self.n += (c >= b' ') as usize;
                continue;
            }
            let (line, n) = (self.line, core::mem::take(&mut self.n));
            let text = line.get(..n).and_then(|l| core::str::from_utf8(l).ok()).unwrap_or("?");
            if n > 0 {
                let good = self.command(text, send, did).is_some();
                say(send, format_args!("{}", if good { "OK" } else { "ERROR" }));
                self.after(text, did);
            }
        }
    }

    /// The last of the questions before it is ready: it wants to be told of
    /// changes.
    fn after(&mut self, text: &str, did: &mut dyn FnMut(Did)) {
        if text.starts_with("AT+CMER=") && !self.ready {
            self.ready = true;
            did(Did::Ready);
        }
    }

    /// None: it is not known here.
    fn command(&mut self, text: &str, send: Send, did: &mut dyn FnMut(Did)) -> Option<()> {
        let (name, value) = match text.find('=') {
            Some(at) if !text.ends_with("=?") => (&text[..at], &text[at + 1..]),
            _ => (text, ""),
        };
        let mut say = |t: core::fmt::Arguments| say(send, t);
        match name {
            "AT+BRSF" => {
                self.features = number(value)?;
                say(format_args!("+BRSF: {}", REFUSES | INDICATORS | if self.can { CODECS } else { 0 }));
            }
            "AT+BAC" => self.wide = value.split(',').any(|c| number(c) == Some(2)),
            "AT+CIND=?" => say(format_args!(
                "+CIND: (\"service\",(0,1)),(\"call\",(0,1)),(\"callsetup\",(0-3)),(\"callheld\",(0-2)),(\"signal\",(0-5)),(\"roam\",(0,1)),(\"battchg\",(0-5))"
            )),
            "AT+CIND?" => say(format_args!("+CIND: 0,0,0,0,0,0,5")),
            "AT+CHLD=?" => say(format_args!("+CHLD: (0)")),
            "AT+BIND=?" => say(format_args!("+BIND: (2)")),
            // It may tell of its battery.
            "AT+BIND?" => say(format_args!("+BIND: 2,1")),
            "AT+BIEV" => {
                let (what, v) = value.split_once(',')?;
                if number(what) == Some(2) {
                    self.full(number(v).filter(|v| *v <= 100)? as u8, did);
                }
            }
            "AT+XAPL" => say(format_args!("+XAPL=arcane,2")),
            // How many there are, then what and how much by turns: the
            // battery (1) in tenths, less one.
            "AT+IPHONEACCEV" => {
                let mut all = value.split(',').skip(1);
                while let (Some(what), Some(v)) = (all.next(), all.next()) {
                    if number(what) == Some(1) {
                        self.full((number(v).filter(|v| *v <= 9)? as u8 + 1) * 10, did);
                    }
                }
            }
            "AT+BCS" => did(Did::Codec(match number(value)? {
                1 => false,
                2 if self.can => true,
                _ => return None,
            })),
            "AT+COPS?" => say(format_args!("+COPS: 0")),
            "AT+CMER" | "AT+COPS" | "AT+CMEE" | "AT+CLIP" | "AT+CCWA" | "AT+NREC" | "AT+VGS" | "AT+VGM" | "AT+BIA" | "AT+BIND" | "AT+CLCC" | "AT+BCC" => {}
            _ => return None,
        }
        Some(())
    }

    fn full(&mut self, percent: u8, did: &mut dyn FnMut(Did)) {
        self.battery = Some(percent);
        did(Did::Battery(percent));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(g: &mut Gateway, text: &str) -> (String, Vec<Did>) {
        let (mut out, mut did) = (vec![], vec![]);
        // As it may come: in pieces.
        for part in text.as_bytes().chunks(7) {
            g.receive(part, &mut |p| out.extend(p), &mut |d| did.push(d));
        }
        (String::from_utf8(out).unwrap().replace("\r\n", "|"), did)
    }

    #[test]
    fn a_headset_gets_ready() {
        let mut g = Gateway::new(true);
        assert_eq!(told(&mut g, "AT+BRSF=959\r").0, "|+BRSF: 1568||OK|");
        assert_eq!(told(&mut g, "AT+BAC=1,2\r"), ("|OK|".into(), vec![]));
        assert!(told(&mut g, "AT+CIND=?\rAT+CIND?\r").0.ends_with("(0-5))||OK||+CIND: 0,0,0,0,0,0,5||OK|"));
        assert_eq!(told(&mut g, "AT+CMER=3, 0, 0, 1\r"), ("|OK|".into(), vec![Did::Ready]));
        assert_eq!(told(&mut g, "AT+CMER=3,0,0,1\rATD123;\r").0, "|OK||ERROR|");
        assert_eq!(told(&mut g, "AT+BIND=1,2\rAT+BIND=?\rAT+BIND?\rAT+BIEV=2,85\r"), ("|OK||+BIND: (2)||OK||+BIND: 2,1||OK||OK|".into(), vec![Did::Battery(85)]));
        assert_eq!(told(&mut g, "AT+XAPL=ABCD-1234-0100,10\rAT+IPHONEACCEV=2,1,6,2,0\r").1, vec![Did::Battery(70)]);
        assert!(g.wide());
        let mut out: Vec<u8> = vec![];
        assert!(g.offer(true, &mut |p| out.extend(p)));
        assert_eq!(out, b"\r\n+BCS: 2\r\n");
        assert_eq!(told(&mut g, "AT+BCS=2\r").1, [Did::Codec(true)]);
        // An old one, or an old adapter.
        let mut g = Gateway::new(true);
        told(&mut g, "AT+BRSF=0\r");
        assert!(!g.wide() && !g.offer(false, &mut |_| panic!()));
        let mut g = Gateway::new(false);
        assert_eq!(told(&mut g, "AT+BRSF=959\rAT+BAC=1,2\r").0, "|+BRSF: 1056||OK||OK|");
        assert!(!g.wide());
    }

    #[test]
    fn nonsense_is_an_error() {
        let mut g = Gateway::new(true);
        let long = "A".repeat(500) + "\r";
        for t in ["AT\r", "AT+BIEV=2\r", "AT+BIEV=2,101\r", "AT+BRSF=\r", "AT+BCS=7\r", "AT+IPHONEACCEV=1,1,99\r", "\u{fc}\r", &long] {
            assert_eq!(told(&mut g, t), ("|ERROR|".into(), vec![]), "{t:?}");
        }
        assert_eq!(told(&mut g, "\r\r\n\r").0, "");
    }
}
