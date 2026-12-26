//! The codecs of Intel HD Audio, the sound of nearly every PC since 2005: a
//! codec is a graph of widgets, and jinxed finds a way from a converter (DAC)
//! to each speaker, line-out and headphone pin, then opens it. The
//! controller is `azalia.rs`; here is what a test can check.

/// Asks a codec's node something; None if it does not answer.
pub trait Codec {
    /// `verb`: its 20 bits, the payload included.
    fn ask(&mut self, node: u8, verb: u32) -> Option<u32>;

    /// The PC it is in (`quirks`); 0: not known.
    fn board(&self) -> u32 {
        0
    }
}

mod quirks;

/// The stream the converters play, the one they record, and their shape:
/// 48 kHz, 16-bit, stereo.
pub const STREAM: u8 = 1;
pub const STREAM_IN: u8 = 2;
pub const FORMAT: u16 = 0x0011;

const PARAMETER: u32 = 0xF0000;
const CONNECTION: u32 = 0xF0200;
const POWER_NOW: u32 = 0xF0500;
const PIN_SENSE: u32 = 0xF0900;
const PIN_CONFIG: u32 = 0xF1C00;
const SELECT: u32 = 0x70100;
const POWER: u32 = 0x70500;
const CONVERTER: u32 = 0x70600;
const PIN_CONTROL: u32 = 0x70700;
const EAPD: u32 = 0x70C00;
const SET_FORMAT: u32 = 0x20000;
const SET_AMP: u32 = 0x30000;

const P_NODES: u32 = 0x04;
const P_GROUP: u32 = 0x05;
const P_WIDGET: u32 = 0x09;
const P_PIN: u32 = 0x0C;
const P_AMP_IN: u32 = 0x0D;
const P_CONNECTIONS: u32 = 0x0E;
const P_AMP_OUT: u32 = 0x12;

const DAC: u32 = 0;
const ADC: u32 = 1;
const MIXER: u32 = 2;
const SELECTOR: u32 = 3;
const PIN: u32 = 4;

/// Widgets between a pin and its DAC, both counted, at most.
const DEPTH: usize = 6;
const MAX_PINS: usize = 8;
const OUT_ON: u32 = 0x40;
const HEADPHONES_ON: u32 = 0x80;
const IN_ON: u32 = 0x20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    LineOut,
    Speaker,
    Headphones,
}

/// A pin that plays.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Out {
    pub pin: u8,
    pub kind: Kind,
    /// It can say whether something is plugged in.
    pub senses: bool,
}

/// What a codec plays on.
#[derive(Clone, Copy)]
pub struct Outs {
    all: [Option<Out>; MAX_PINS],
    /// Headphones are in: the speakers are off.
    plugged: bool,
}

impl Outs {
    pub fn iter(&self) -> impl Iterator<Item = Out> + '_ {
        self.all.iter().flatten().copied()
    }

    /// Looks at the headphone sockets: with something in one, the speakers
    /// are off. None if the codec does not answer any more.
    pub fn follow(&mut self, c: &mut impl Codec) -> Option<()> {
        let mut plugged = false;
        for o in self.iter().filter(|o| o.kind == Kind::Headphones && o.senses) {
            plugged |= c.ask(o.pin, PIN_SENSE)? >> 31 != 0;
        }
        if plugged != self.plugged {
            self.plugged = plugged;
            for o in self.iter().filter(|o| o.kind == Kind::Speaker) {
                c.ask(o.pin, PIN_CONTROL | if plugged { 0 } else { OUT_ON })?;
            }
        }
        Some(())
    }
}

fn parameter(c: &mut impl Codec, node: u8, p: u32) -> Option<u32> {
    c.ask(node, PARAMETER | p)
}

/// What `pin` is wired to.
fn config(c: &mut impl Codec, pin: u8) -> Option<u32> {
    let said = c.ask(pin, PIN_CONFIG)?;
    Some(quirks::pin(parameter(c, 0, 0)?, c.board(), pin, said))
}

/// The nodes right under `node`: the first one and the one after the last.
fn under(c: &mut impl Codec, node: u8) -> Option<(u8, u8)> {
    let v = parameter(c, node, P_NODES)?;
    let (first, n) = ((v >> 16) as u8, v as u8);
    Some((first, first.saturating_add(n)))
}

fn widget_kind(caps: u32) -> u32 {
    caps >> 20 & 0xF
}

/// The nodes `node` hears, in the order it chooses them by.
struct Heard {
    nodes: [u8; 32],
    n: usize,
}

fn heard(c: &mut impl Codec, node: u8) -> Option<Heard> {
    let length = parameter(c, node, P_CONNECTIONS)?;
    // Long entries are for nodes above 127.
    let (per, bits) = if length & 0x80 != 0 { (2, 16) } else { (4, 8) };
    let mut h = Heard { nodes: [0; 32], n: 0 };
    let mut last = 0;
    let mut v = 0;
    for entry in 0..length & 0x7F {
        if entry % per == 0 {
            v = c.ask(node, CONNECTION | entry)?;
        }
        // The top bit: from the one after the last to this one.
        let range = v >> (bits - 1) & 1 != 0;
        let to = v & ((1 << (bits - 1)) - 1) & 0xFF;
        v >>= bits;
        for nid in if range && last < to { last + 1 } else { to }..=to {
            if h.n < h.nodes.len() {
                h.nodes[h.n] = nid as u8;
                h.n += 1;
            }
        }
        last = to;
    }
    Some(h)
}

/// The way from a pin to a DAC: each node, and which of the nodes it hears
/// is next (the DAC's own number means nothing).
struct Way {
    steps: [(u8, u8); DEPTH],
    n: usize,
}

struct Search<'a, C: Codec> {
    c: &'a mut C,
    /// What each node was set to hear for the pins before; 0: free, else
    /// the index and 1.
    set: [u8; 256],
    /// Nodes still looked at, in all: a broken codec must not hold the boot.
    left: &'a mut u32,
}

impl<C: Codec> Search<'_, C> {
    /// From `node` against the sound: from a pin to a DAC, or from an ADC to
    /// the pin `mic`.
    fn way(&mut self, node: u8, mic: Option<u8>, way: &mut Way) -> Option<bool> {
        let kind = widget_kind(parameter(self.c, node, P_WIDGET)?);
        *self.left = self.left.saturating_sub(1);
        if *self.left == 0 || way.n == DEPTH || way.steps[..way.n].iter().any(|s| s.0 == node) {
            return Some(false);
        }
        let at = way.n;
        way.steps[at] = (node, 0);
        way.n += 1;
        if mic.map_or(kind == DAC, |m| node == m) {
            return Some(true);
        }
        if matches!(kind, MIXER | SELECTOR) || (matches!(kind, PIN | ADC) && at == 0) {
            let h = heard(self.c, node)?;
            for (i, &next) in h.nodes[..h.n].iter().enumerate() {
                let set = self.set[node as usize];
                if kind != MIXER && set != 0 && set != i as u8 + 1 {
                    continue;
                }
                way.steps[at].1 = i as u8;
                if self.way(next, mic, way)? {
                    return Some(true);
                }
            }
        }
        way.n = at;
        Some(false)
    }

    /// Wakes, chooses and opens all of `way`.
    fn open(&mut self, way: &Way, group: u8) -> Option<()> {
        let records = widget_kind(parameter(self.c, way.steps[0].0, P_WIDGET)?) == ADC;
        for (i, &(node, index)) in way.steps[..way.n].iter().enumerate() {
            let caps = parameter(self.c, node, P_WIDGET)?;
            let kind = widget_kind(caps);
            // It has a power state of its own.
            if caps & 1 << 10 != 0 {
                self.c.ask(node, POWER)?;
            }
            // A microphone's pin, the last, hears nothing itself.
            if kind != DAC && !(records && i == way.n - 1) {
                self.set[node as usize] = index + 1;
                if kind != MIXER && heard(self.c, node)?.n > 1 {
                    self.c.ask(node, SELECT | index as u32)?;
                }
            }
            // Its amplifiers at 0 dB, both sides: the one of what it hears,
            // and the one it speaks through. The widget's own, or the
            // group's.
            let owner = if caps & 1 << 3 != 0 { node } else { group };
            if caps & 1 << 1 != 0 && kind != DAC {
                let gain = parameter(self.c, owner, P_AMP_IN)? & 0x7F;
                // A selector or a pin with one input amplifier has it at 0.
                let which = if kind == MIXER { index as u32 & 0xF } else { 0 };
                self.c.ask(node, SET_AMP | 0x7000 | which << 8 | gain)?;
                // What else is mixed there is not to be recorded.
                if records && kind == MIXER {
                    for other in (0..heard(self.c, node)?.n as u32).take(16).filter(|o| *o != which) {
                        self.c.ask(node, SET_AMP | 0x7080 | other << 8)?;
                    }
                }
            }
            if caps & 1 << 2 != 0 {
                let gain = parameter(self.c, owner, P_AMP_OUT)? & 0x7F;
                self.c.ask(node, SET_AMP | 0xB000 | gain)?;
            }
            if matches!(kind, DAC | ADC) {
                self.c.ask(node, SET_FORMAT | FORMAT as u32)?;
                self.c.ask(node, CONVERTER | (if records { STREAM_IN } else { STREAM } as u32) << 4)?;
            }
        }
        Some(())
    }
}

/// Opens every speaker, line-out and headphone pin of the codec that has a
/// way to a DAC. None if it has none (a screen's codec), or stops
/// answering.
///
/// shortcut: sound through HDMI and SPDIF, and amplifiers that are chips of
/// their own (on I2C, in many laptops since about 2021), are left out; add
/// them when a PC needs it.
pub fn set_up(c: &mut impl Codec) -> Option<Outs> {
    let (from, to) = under(c, 0)?;
    // For the whole codec, whatever it says it holds.
    let mut left = 2000;
    for group in from..to {
        if left > 0 && parameter(c, group, P_GROUP)? & 0xFF == 1 {
            c.ask(group, POWER)?;
            // It may take some 10 ms to be awake: a question takes 40 us.
            for _ in 0..1000 {
                if c.ask(group, POWER_NOW)? >> 4 & 0xF == 0 {
                    break;
                }
            }
            quirks::prepare(c, group)?;
            if let Some(outs) = set_up_group(c, group, &mut left) {
                return Some(outs);
            }
        }
    }
    None
}

fn set_up_group(c: &mut impl Codec, group: u8, left: &mut u32) -> Option<Outs> {
    let mut outs = Outs { all: [None; MAX_PINS], plugged: false };
    let mut n = 0;
    let (from, to) = under(c, group)?;
    let mut s = Search { c, set: [0; 256], left };
    // Speakers choose their way first.
    for wanted in [Kind::Speaker, Kind::LineOut, Kind::Headphones] {
        for pin in from..to {
            if *s.left == 0 {
                break;
            }
            *s.left -= 1;
            let caps = parameter(s.c, pin, P_WIDGET)?;
            // Not a pin, or a digital one.
            if widget_kind(caps) != PIN || caps & 1 << 9 != 0 || n == MAX_PINS {
                continue;
            }
            let (can, config) = (parameter(s.c, pin, P_PIN)?, config(s.c, pin)?);
            let kind = match config >> 20 & 0xF {
                0 => Kind::LineOut,
                1 => Kind::Speaker,
                2 => Kind::Headphones,
                _ => continue,
            };
            // It cannot play, or no wire leaves it.
            if kind != wanted || can & 1 << 4 == 0 || config >> 30 == 1 {
                continue;
            }
            let mut way = Way { steps: [(0, 0); DEPTH], n: 0 };
            if !s.way(pin, None, &mut way)? {
                continue;
            }
            s.open(&way, group)?;
            let control = OUT_ON | if kind == Kind::Headphones && can & 1 << 3 != 0 { HEADPHONES_ON } else { 0 };
            s.c.ask(pin, PIN_CONTROL | control)?;
            if can & 1 << 16 != 0 {
                s.c.ask(pin, EAPD | 2)?;
            }
            // Bit 8 of the config: the socket says nothing of a plug.
            let senses = can & 1 << 2 != 0 && config & 1 << 8 == 0;
            outs.all[n] = Some(Out { pin, kind, senses });
            n += 1;
        }
    }
    (n > 0).then_some(outs)
}

/// A pin that hears: how much it is preferred, and whether it can say that
/// something is plugged in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct In {
    pub pin: u8,
    /// More is better, once something is in it: the microphone of a
    /// headset, the PC's own, another socket.
    liked: u8,
    senses: bool,
    /// The voltage a microphone wants, for the pin's control.
    volts: u32,
}

/// What a codec records from.
pub struct Ins {
    group: u8,
    all: [Option<In>; MAX_PINS],
    /// The pin that is listened to, and its ADC.
    now: Option<(u8, u8)>,
}

impl Ins {
    /// The pins that hear of the codec's first audio group, not opened yet.
    /// None if it has none, or no way to record.
    ///
    /// shortcut: the microphones of laptops made since about 2019 often hang
    /// on a signal processor beside the codec, which needs its maker's
    /// program (`azalia` uses the controller without it): they stay silent,
    /// a headset or a USB one does not.
    pub fn find(c: &mut impl Codec) -> Option<Ins> {
        let (from, to) = under(c, 0)?;
        let group = (from..to).find(|&g| parameter(c, g, P_GROUP).is_some_and(|v| v & 0xFF == 1))?;
        let mut ins = Ins { group, all: [None; MAX_PINS], now: None };
        let mut n = 0;
        let (from, to) = under(c, group)?;
        for pin in from..to {
            if n == MAX_PINS || widget_kind(parameter(c, pin, P_WIDGET)?) != PIN {
                continue;
            }
            let (can, config) = (parameter(c, pin, P_PIN)?, config(c, pin)?);
            let socket = config >> 30 != 2;
            let liked = match config >> 20 & 0xF {
                0xA if socket => 6,
                0xA => 4,
                8 => 2,
                _ => continue,
            };
            if can & 1 << 5 == 0 || config >> 30 == 1 {
                continue;
            }
            // 80 % of the supply if it has it, else half.
            let volts = match can >> 8 & 0xFF {
                _ if liked == 2 => 0,
                v if v & 1 << 4 != 0 => 4,
                v if v & 1 << 1 != 0 => 1,
                _ => 0,
            };
            ins.all[n] = Some(In { pin, liked, senses: socket && can & 1 << 2 != 0 && config & 1 << 8 == 0, volts });
            n += 1;
        }
        (n > 0).then_some(ins)
    }

    /// The pin that is listened to.
    pub fn now(&self) -> Option<u8> {
        self.now.map(|n| n.0)
    }

    /// Listens to the best pin there is now: one with something in it, or
    /// that cannot say. None if the codec does not answer any more, or has
    /// no way from any.
    pub fn follow(&mut self, c: &mut impl Codec) -> Option<()> {
        let mut order = self.all;
        for i in order.iter_mut() {
            if let Some(p) = i {
                let empty = p.senses && c.ask(p.pin, PIN_SENSE)? >> 31 == 0;
                // The PC's own before a socket that may be empty.
                p.liked = if empty { 0 } else if p.senses || p.liked == 4 { p.liked } else { p.liked / 2 };
            }
        }
        order.sort_unstable_by_key(|i| core::cmp::Reverse(i.map(|p| p.liked)));
        for p in order.into_iter().flatten() {
            if self.now() == Some(p.pin) || self.open(c, p)? {
                return Some(());
            }
        }
        None
    }

    fn open(&mut self, c: &mut impl Codec, p: In) -> Option<bool> {
        let mut left = 2000;
        let (from, to) = under(c, self.group)?;
        c.ask(self.group, POWER)?;
        let mut s = Search { c, set: [0; 256], left: &mut left };
        for adc in from..to {
            if widget_kind(parameter(s.c, adc, P_WIDGET)?) != ADC {
                continue;
            }
            let mut way = Way { steps: [(0, 0); DEPTH], n: 0 };
            if s.way(adc, Some(p.pin), &mut way)? {
                // Two ADCs must never record the same stream.
                if let Some((pin, adc)) = self.now {
                    s.c.ask(adc, CONVERTER)?;
                    s.c.ask(pin, PIN_CONTROL)?;
                }
                s.open(&way, self.group)?;
                s.c.ask(p.pin, PIN_CONTROL | IN_ON | p.volts)?;
                self.now = Some((p.pin, adc));
                return Some(true);
            }
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests;
