//! A Wi-Fi station: it looks for networks, joins the ones it knows, moves to
//! a better access point of the same network, and comes back when it lost
//! one. It has no hardware (`Radio`) and never waits: `step` is called at
//! every tick, `receive` with each frame.
//!
//! What it does against the attacks of the last years: KRACK in `keys` and
//! `ccmp`; FragAttacks (CVE-2020-24586 to 26147) in `data` and `pieces`; a
//! network known with a password is never joined without protection, nor with
//! WPA2 once it said it has only WPA3.

use crate::crypto::{p256::Point, sha1::Pbkdf2, wipe};

use super::ccmp::{self, Keys, Opened};
use super::frame::{self, element, is_group, Bss, Head, Kept, Rates, Rsn, Writer, ALL_RATES};
use super::keys::{Handshake, Said, ANSWER};
use super::known::{Known, Network};
use super::sae::{self, Sae, COMMIT};
use super::{Mac, Name, Secret, Security};

pub(super) mod blocks;

pub use blocks::{Block, Room, LANES};
use blocks::Lane;

/// What sends for the station, and hears.
pub trait Radio {
    /// Listens on `channel` from now on, with `peer` as the access point.
    fn tune(&mut self, channel: u8, peer: Option<Peer>);
    /// Whether it does what `tune` asked for last.
    fn ready(&self) -> bool;
    /// False if there is no room: the frame is lost.
    fn send(&mut self, frame: &[u8], data: bool) -> bool;
    fn has_room(&self) -> bool;
    /// Whether `random` is good enough for keys yet.
    fn strong(&self) -> bool;
    fn random(&mut self, out: &mut [u8]);
    /// The channel to listen on after this one: those of 2.4 GHz, if the
    /// radio has no others.
    fn after(&self, channel: u8) -> Option<u8> {
        (channel < CHANNELS).then_some(channel + 1)
    }
    /// Whether the station may speak first on it.
    fn asks(&self, channel: u8) -> bool {
        channel <= ASK_UP_TO
    }
    /// The station has no access point any more: what it sent last is still
    /// to go out.
    fn leave(&mut self) {}
    /// How wide a channel it hears around this one with this access point,
    /// in MHz: 20, 40, or 80 with 802.11ac.
    fn widest(&self, _channel: u8, _bssid: &Mac) -> u8 {
        20
    }
    /// Whether it may use 802.11n on this channel.
    fn n(&self, _channel: u8) -> bool {
        true
    }
    /// How many streams of 802.11n it hears at once.
    fn streams(&self) -> usize {
        1
    }
    /// The access point wants to send blocks of frames, on this lane of
    /// `LANES`; None: no more. False if there are none with this radio.
    fn block(&mut self, _lane: usize, _what: Option<Block>) -> bool {
        false
    }
    /// Whether it is ready for what `block` asked for last; None: not yet.
    fn blocks(&self, _lane: usize) -> Option<bool> {
        None
    }
}

/// The access point the station is with, for the hardware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub bssid: Mac,
    /// Its number for the station: 0 until it is associated.
    pub aid: u16,
    pub rates: Rates,
    pub ht: bool,
    /// How wide the channel is, in MHz.
    pub wide: u8,
    pub short_slot: bool,
    pub short_preamble: bool,
    pub interval: u16,
}

/// Why a network was not joined, or was left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Password,
    NoAnswer,
    /// The access point said no, with this status or reason.
    Refused(u16),
    /// Its signed messages are not what its beacons say.
    Fake,
    Lost,
    NotFound,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::Password => lang::key!("the password is wrong"),
            Why::NoAnswer => lang::key!("it does not answer"),
            Why::Refused(_) => lang::key!("it refused"),
            Why::Fake => lang::key!("it may not be the real one"),
            Why::Lost => lang::key!("the connection was lost"),
            Why::NotFound => lang::key!("it is not near"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    /// Nothing known is near.
    Idle,
    Looking,
    Joining,
    Online,
}

/// A network for the list: of its access points, the one heard best.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Near {
    pub name: Name,
    pub signal: i8,
    pub channel: u8,
    pub security: Security,
    pub known: bool,
    pub used: bool,
}

/// Access points remembered, and how long (ms).
const MAX_SEEN: usize = 32;
const FRESH: u64 = 30_000;
/// The channels of 2.4 GHz; on the last two only access points speak first.
pub const CHANNELS: u8 = 13;
pub const ASK_UP_TO: u8 = 11;
/// How long each channel is listened to: longer than most beacons take.
const LISTEN: u64 = 110;
/// Between two channels while a connection is in use.
const HOME: u64 = 150;
/// How long an answer may take, and how often a frame is sent.
const ANSWER_MS: u64 = 1000;
const TRIES: u8 = 3;
const SHAKE_MS: u64 = 5000;
/// Without a sign of the access point: asked for one, then left.
const DOUBT: u64 = 3000;
const GONE: u64 = 8000;
/// A frame now and then, so that the access point does not forget us.
const ALIVE: u64 = 30_000;
/// Below this signal a better access point is looked for, this often.
const WEAK: i32 = -70;
const LOOK_BETTER: u64 = 60_000;
const BETTER: i32 = 8;
/// Rounds of the password's hash in a tick (4 ms): 0.63 s for all, and the desktop
/// goes on.
const ROUNDS: u32 = 26;
/// The longest frame put together again from its pieces.
const PIECES: usize = 2346;
/// The longest token of an access point that has many to answer.
const TOKEN: usize = 160;

const ETHER_EAPOL: u16 = 0x888E;
const SNAP: [u8; 6] = [0xAA, 0xAA, 3, 0, 0, 0];

#[derive(Clone, Copy)]
struct Seen {
    bss: Bss,
    fails: u8,
    not_before: u64,
}

/// What is being joined, and how.
#[derive(Clone, Copy)]
struct Target {
    bss: Bss,
    net: Network,
    trial: bool,
    /// The kind of key (0: none), and whether management frames are
    /// protected.
    akm: u8,
    pmf: bool,
    hash: bool,
    aid: u16,
    /// The width that both sides have.
    wide: u8,
}

#[derive(Clone)]
enum Phase {
    /// Until a time.
    Rest(u64),
    Look,
    /// The password's hash.
    Hash(Pbkdf2),
    Tune,
    /// Waiting for an answer to the frame sent `tries` times, until then.
    Commit,
    Confirm,
    Auth,
    Assoc,
    Shake,
    On,
}

/// A frame in pieces.
/// shortcut: one at a time, the pieces of a second one end the first; more
/// when an access point sends several at once.
struct Pieces {
    /// The number of the frame, the priority, and the next piece.
    seq: u16,
    qos: Option<u16>,
    next: u8,
    last: Opened,
    until: u64,
    to: Mac,
    from: Mac,
    /// Text, after room for an Ethernet header.
    buf: [u8; ROOM + PIECES],
    len: usize,
}

/// Room before a frame's text for the header the stack wants.
const ROOM: usize = 14;

/// The sweep over the channels.
#[derive(Clone, Copy)]
struct Sweep {
    /// 0: none.
    channel: u8,
    /// When the channel is done; 0: not tuned to it yet.
    until: u64,
    /// Back on the access point's channel for a moment.
    home: bool,
}

pub struct Station {
    pub mac: Mac,
    seen: [Option<Seen>; MAX_SEEN],
    phase: Phase,
    /// When what the phase waits for is late, and how often it was sent.
    until: u64,
    tries: u8,
    target: Option<Target>,
    /// The network the user asked for, known once it worked.
    trial: Option<Network>,
    /// The user left the network: nothing is joined by itself.
    left: bool,
    sae: Option<Sae>,
    token: ([u8; TOKEN], usize),
    /// WPA2's key and WPA3's point, of the network they were made for.
    pmk: Option<(Name, Secret, [u8; 32])>,
    point: Option<(Name, Secret, Point)>,
    shake: Option<Handshake>,
    keys: Keys,
    /// A protected frame came: from now on nothing else is taken.
    sealed: bool,
    pieces: Pieces,
    lanes: [Lane; LANES],
    /// For blocks of frames, which are refused without it.
    pub room: Option<&'static mut Room>,
    seq: u16,
    sweep: Sweep,
    /// The list is looked at until then.
    watched: u64,
    swept: u64,
    /// The last sign of the access point, of the station, and the average
    /// signal (in 1/16 dBm).
    heard: u64,
    spoke: u64,
    signal: i32,
    /// An unsigned goodbye came: the access point is asked, until then.
    query: Option<(u64, u8, u16)>,
    pub error: Option<(Name, Why)>,
    out: [u8; 1700],
}

impl Station {
    pub fn new(mac: Mac) -> Station {
        Station {
            mac,
            seen: [None; MAX_SEEN],
            phase: Phase::Rest(0),
            until: 0,
            tries: 0,
            target: None,
            trial: None,
            left: false,
            sae: None,
            token: ([0; TOKEN], 0),
            pmk: None,
            point: None,
            shake: None,
            keys: Keys::default(),
            sealed: false,
            pieces: Pieces { seq: 0, qos: None, next: 0, last: Opened { number: 0, key: 0 }, until: 0, to: [0; 6], from: [0; 6], buf: [0; ROOM + PIECES], len: 0 },
            lanes: [Lane::OFF; LANES],
            room: None,
            seq: 0,
            sweep: Sweep { channel: 0, until: 0, home: false },
            watched: 0,
            swept: 0,
            heard: 0,
            spoke: 0,
            signal: 0,
            query: None,
            error: None,
            out: [0; 1700],
        }
    }

    pub fn state(&self, known: &Known) -> State {
        match self.phase {
            _ if !known.on => State::Off,
            Phase::Rest(_) => State::Idle,
            Phase::Look => State::Looking,
            Phase::On => State::Online,
            _ => State::Joining,
        }
    }

    pub fn online(&self) -> bool {
        matches!(self.phase, Phase::On)
    }

    /// The network in use or being joined, its access point, and the signal.
    pub fn with(&self) -> Option<(Name, Mac, i8)> {
        self.target.map(|t| (t.net.name, t.bss.bssid, (self.signal / 16) as i8))
    }

    /// How the connection is protected: "WPA3"…
    pub fn protection(&self) -> &'static str {
        match self.target.map(|t| t.akm) {
            Some(frame::SAE) => "WPA3",
            Some(0) => "unprotected",
            Some(_) => "WPA2",
            None => "",
        }
    }

    /// The networks near, the best heard first, into `out`; how many.
    pub fn list(&self, known: &Known, now: u64, out: &mut [Near]) -> usize {
        let mut n = 0;
        for s in self.seen.iter().flatten().filter(|s| now.saturating_sub(s.bss.seen) < 2 * FRESH && !s.bss.name.get().is_empty()) {
            let b = &s.bss;
            let used = self.target.is_some_and(|t| t.net.name == b.name) && self.online();
            let new = Near { name: b.name, signal: b.signal, channel: b.channel, security: b.security, known: known.find(&b.name).is_some(), used };
            if let Some(o) = out[..n].iter_mut().find(|o| o.name == b.name && (o.security == Security::Open) == (b.security == Security::Open)) {
                if o.signal < new.signal {
                    *o = new;
                }
            } else if n < out.len() {
                out[n] = new;
                n += 1;
            }
        }
        out[..n].sort_unstable_by_key(|n| (!n.used, core::cmp::Reverse(n.signal), n.name.b));
        n
    }

    /// The user looks at the list: it is kept fresh for a while.
    pub fn watch(&mut self, now: u64) {
        self.watched = now + 15_000;
    }

    /// Joins `net` now: an error is told, and then what is known is joined.
    pub fn connect(&mut self, net: Network, radio: &mut dyn Radio) {
        self.leave(radio);
        self.trial = Some(net);
        self.left = false;
        self.error = None;
        for s in self.seen.iter_mut().flatten().filter(|s| s.bss.name == net.name) {
            (s.fails, s.not_before) = (0, 0);
        }
    }

    /// Leaves the network, and joins none until asked to.
    pub fn disconnect(&mut self, radio: &mut dyn Radio) {
        self.leave(radio);
        self.trial = None;
        self.left = true;
    }

    /// The user forgot `name`, or knows another password.
    pub fn forgotten(&mut self, name: &Name, radio: &mut dyn Radio) {
        if self.target.is_some_and(|t| t.net.name == *name) {
            self.leave(radio);
        }
        self.trial = self.trial.filter(|t| t.name != *name);
        self.pmk = None;
        self.point = None;
    }

    /// Says goodbye, if there is somebody to say it to, and lets all go.
    fn leave(&mut self, radio: &mut dyn Radio) {
        if matches!(self.phase, Phase::On | Phase::Shake) {
            self.manage(frame::DEAUTH, &[3, 0], radio);
        }
        radio.leave();
        self.drop_all();
        self.phase = Phase::Rest(0);
        self.sweep.channel = 0;
    }

    fn drop_all(&mut self) {
        self.sae = None;
        self.shake = None;
        self.keys = Keys::default();
        self.sealed = false;
        self.pieces.next = 0;
        self.lanes = [Lane::OFF; LANES];
        self.query = None;
        self.target = None;
        self.tries = 0;
    }

    /// The network was not joined, or is lost: another access point of it,
    /// or this one again after a while.
    fn fail(&mut self, why: Why, now: u64, radio: &mut dyn Radio) {
        let Some(t) = self.target else { return };
        self.error = Some((t.net.name, why));
        let mut fails = 0;
        if let Some(s) = self.seen.iter_mut().flatten().find(|s| s.bss.bssid == t.bss.bssid) {
            // One that worked until now is tried again at once.
            if why != Why::Lost {
                s.fails = s.fails.saturating_add(1);
                s.not_before = now + (500 << s.fails.min(7));
            }
            fails = s.fails;
        }
        // A new password that is wrong is not tried for ever.
        if t.trial && (matches!(why, Why::Password | Why::Fake) || fails >= TRIES) {
            self.trial = None;
        }
        self.leave(radio);
        self.phase = Phase::Rest(now + 200);
    }

    /// Whether, and how, `net` can be joined through `b`.
    fn way(b: &Bss, net: &Network) -> Option<(u8, bool, bool)> {
        let r = &b.rsn;
        if b.name != net.name || b.security == Security::Other {
            return None;
        }
        if net.secret.get().is_empty() || b.security == Security::Open {
            return (net.secret.get().is_empty() && b.security == Security::Open).then_some((0, false, false));
        }
        // 64 hex digits are WPA2's key, not a password.
        if r.sae && r.pmf && net.secret.get().len() < super::MAX_SECRET {
            return Some((frame::SAE, true, b.hash_to_element()));
        }
        if net.only_wpa3 {
            return None;
        }
        match (r.psk_sha256 && r.pmf, r.psk) {
            (true, _) => Some((frame::PSK_SHA256, true, false)),
            (_, true) => Some((frame::PSK, r.pmf, false)),
            _ => None,
        }
    }

    /// The best access point to join: of the network asked for if there is
    /// one, or of the known ones.
    fn choose(&self, known: &Known, only: Option<&Name>, now: u64) -> Option<Target> {
        let mut best: Option<Target> = None;
        for s in self.seen.iter().flatten().filter(|s| s.not_before <= now && now.saturating_sub(s.bss.seen) < FRESH) {
            let nets = known.iter().filter(|n| self.trial.is_none() && !self.left && only.is_none_or(|o| n.name == *o));
            for net in self.trial.iter().chain(nets) {
                let Some((akm, pmf, hash)) = Station::way(&s.bss, net) else { continue };
                if best.is_none_or(|b| b.bss.signal < s.bss.signal) {
                    best = Some(Target { bss: s.bss, net: *net, trial: self.trial.is_some(), akm, pmf, hash, aid: 0, wide: 20 });
                }
            }
        }
        best
    }

    /// What the radio needs of the access point.
    fn peer(&self) -> Option<Peer> {
        self.target.map(|t| Peer {
            bssid: t.bss.bssid,
            aid: t.aid,
            rates: t.bss.rates,
            ht: t.bss.ht,
            wide: t.wide,
            short_slot: t.bss.short_slot,
            short_preamble: t.bss.short_preamble,
            interval: t.bss.interval,
        })
    }

    fn join(&mut self, mut t: Target, radio: &mut dyn Radio) {
        t.wide = t.bss.wide.min(radio.widest(t.bss.channel, &t.bss.bssid));
        self.drop_all();
        self.sweep.channel = 0;
        self.signal = t.bss.signal as i32 * 16;
        t.bss.ht &= radio.n(t.bss.channel);
        self.target = Some(t);
        let (name, secret) = (t.net.name, t.net.secret);
        self.phase = Phase::Tune;
        if matches!(t.akm, frame::PSK | frame::PSK_SHA256) && !self.pmk.is_some_and(|k| (k.0, k.1) == (name, secret)) {
            let mut key = [0; 32];
            if secret.get().len() == super::MAX_SECRET {
                let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
                key.iter_mut().zip(secret.get().chunks(2)).for_each(|(k, p)| *k = digit(p[0]) << 4 | digit(p[1]));
                self.pmk = Some((name, secret, key));
            } else {
                self.phase = Phase::Hash(Pbkdf2::new(secret.get(), name.get(), 4096));
            }
        }
        radio.tune(t.bss.channel, self.peer());
    }

    /// Every tick. True if `known` changed: a network worked, or said that it
    /// has only WPA3.
    pub fn step(&mut self, known: &mut Known, now: u64, radio: &mut dyn Radio) -> bool {
        if !known.on {
            if !matches!(self.phase, Phase::Rest(_)) {
                self.leave(radio);
            }
            return false;
        }
        match &mut self.phase {
            Phase::Rest(until) => {
                let until = *until;
                let wanted = self.trial.is_some() || !self.left && known.iter().next().is_some();
                if now >= until {
                    if let Some(t) = self.choose(known, None, now) {
                        self.join(t, radio);
                    } else if (wanted || now < self.watched) && (self.swept == 0 || now >= self.swept + 5000 || self.trial.is_some()) {
                        self.phase = Phase::Look;
                        self.sweep = Sweep { channel: 1, until: 0, home: false };
                    }
                }
            }
            Phase::Look => {
                if self.sweep(known, now, radio) {
                    let found = self.choose(known, None, now);
                    match (found, self.trial) {
                        (Some(t), _) => self.join(t, radio),
                        (None, Some(t)) if !self.seen.iter().flatten().any(|s| s.bss.name == t.name && s.not_before > now) => {
                            self.error = Some((t.name, Why::NotFound));
                            self.trial = None;
                            self.phase = Phase::Rest(now);
                        }
                        _ => self.phase = Phase::Rest(now + 1000),
                    }
                }
            }
            Phase::Hash(h) => {
                if let (Some(key), Some(t)) = (h.step(ROUNDS), self.target) {
                    self.pmk = Some((t.net.name, t.net.secret, key));
                    self.phase = Phase::Tune;
                }
            }
            Phase::Tune => {
                if radio.ready() && (radio.strong() || self.target.is_some_and(|t| t.akm == 0)) {
                    self.begin(now, radio);
                }
            }
            Phase::Commit | Phase::Confirm | Phase::Auth | Phase::Assoc => {
                if now >= self.until {
                    if self.tries >= TRIES {
                        // An access point that does not answer the second
                        // message has another password.
                        let why = if matches!(self.phase, Phase::Confirm) { Why::Password } else { Why::NoAnswer };
                        self.fail(why, now, radio);
                    } else {
                        self.ask(now, radio);
                    }
                }
            }
            Phase::Shake => {
                if now >= self.until {
                    // Message 2 did not please it: it is signed with a key made
                    // from the password.
                    let old = self.target.is_some_and(|t| t.akm != frame::SAE) && self.shake.as_ref().is_some_and(|s| s.answered);
                    self.fail(if old { Why::Password } else { Why::NoAnswer }, now, radio);
                }
            }
            Phase::On => {
                if self.here() {
                    self.settle(now, radio);
                }
                if self.watch_over(known, now, radio) {
                    return false;
                }
            }
        }
        self.learn(known)
    }

    /// Keeps a network that worked. True if it was not known like that.
    fn learn(&mut self, known: &mut Known) -> bool {
        let (true, Some(t)) = (self.online(), self.target.as_mut()) else { return false };
        // Whoever has its name and offers WPA2 later is not it: that would let
        // them guess the password.
        t.net.only_wpa3 |= t.bss.security == Security::Wpa3 || self.shake.as_ref().is_some_and(|s| s.only_wpa3());
        if !t.trial && known.find(&t.net.name) == Some(&t.net) {
            return false;
        }
        t.trial = false;
        self.trial = None;
        known.put(t.net);
        true
    }

    /// One step of the sweep over the channels. True at its end.
    fn sweep(&mut self, known: &Known, now: u64, radio: &mut dyn Radio) -> bool {
        let s = self.sweep;
        let on = self.online();
        if s.until == 0 {
            let to = if s.home { self.target.map_or(s.channel, |t| t.bss.channel) } else { s.channel };
            radio.tune(to, self.peer());
            if radio.ready() {
                self.sweep.until = now + if s.home { HOME } else { LISTEN };
                if s.home {
                    self.null(false, radio);
                } else if radio.asks(s.channel) {
                    self.probe(&Name::EMPTY, &[0xFF; 6], s.channel, radio);
                    let mut hidden = [None; 4];
                    let of = self.trial.iter().chain(known.iter()).filter(|n| n.hidden);
                    hidden.iter_mut().zip(of).for_each(|(h, n)| *h = Some(n.name));
                    hidden.iter().flatten().for_each(|n| self.probe(n, &[0xFF; 6], s.channel, radio));
                }
            }
            return false;
        }
        if now < s.until {
            return false;
        }
        if on && !s.home {
            self.sweep = Sweep { until: 0, home: true, ..s };
            return false;
        }
        let Some(next) = radio.after(s.channel) else {
            self.sweep.channel = 0;
            self.swept = now;
            return true;
        };
        if on {
            // The access point keeps what is for us meanwhile.
            self.null(true, radio);
        }
        self.sweep = Sweep { channel: next, until: 0, home: false };
        false
    }

    /// While online: the access point is still there, or a better one is.
    /// True if it was left.
    fn watch_over(&mut self, known: &Known, now: u64, radio: &mut dyn Radio) -> bool {
        let Some(t) = self.target else { return true };
        if self.sweep.channel != 0 {
            if self.sweep(known, now, radio) && self.signal / 16 < WEAK {
                let better = |b: &Target| b.bss.bssid != t.bss.bssid && b.bss.signal as i32 >= self.signal / 16 + BETTER;
                if let Some(b) = self.choose(known, Some(&t.net.name), now).filter(better) {
                    self.leave(radio);
                    self.join(b, radio);
                    return true;
                }
            }
            // Away, nothing is heard of the access point.
            self.heard = self.heard.max(now.saturating_sub(DOUBT));
            return false;
        }
        let quiet = now.saturating_sub(self.heard);
        let slow = 10 * t.bss.interval as u64;
        if quiet > GONE.max(slow) {
            self.fail(Why::Lost, now, radio);
            return true;
        }
        if quiet > DOUBT && now >= self.until {
            self.until = now + 500;
            self.probe(&t.net.name, &t.bss.bssid, t.bss.channel, radio);
        }
        if let Some((late, tries, id)) = self.query.filter(|q| now >= q.0) {
            // The access point does not know us any more.
            if tries >= TRIES {
                self.fail(Why::Lost, now, radio);
                return true;
            }
            self.query = Some((late + 300, tries + 1, id));
            let id = id.to_le_bytes();
            self.manage(frame::ACTION, &[8, 0, id[0], id[1]], radio);
        }
        if now.saturating_sub(self.spoke) > ALIVE {
            self.spoke = now;
            self.null(false, radio);
        }
        let every = if now < self.watched { 5000 } else { LOOK_BETTER };
        if (now < self.watched || self.signal / 16 < WEAK) && now >= self.swept + every {
            self.null(true, radio);
            self.sweep = Sweep { channel: 1, until: 0, home: false };
        }
        false
    }

    /// Tuned to the access point: the first message.
    fn begin(&mut self, now: u64, radio: &mut dyn Radio) {
        let Some(t) = self.target else { return };
        self.tries = 0;
        self.token.1 = 0;
        self.phase = Phase::Auth;
        if t.akm == frame::SAE {
            let (name, secret) = (t.net.name, t.net.secret);
            let pwe = if t.hash {
                if !self.point.is_some_and(|p| (p.0, p.1) == (name, secret)) {
                    self.point = Some((name, secret, sae::secret_point(name.get(), secret.get())));
                }
                self.point.map(|p| sae::by_hash(&p.2, &self.mac, &t.bss.bssid))
            } else {
                sae::by_hunting(secret.get(), &self.mac, &t.bss.bssid)
            };
            let Some(pwe) = pwe else { return self.fail(Why::NoAnswer, now, radio) };
            let mut random = [0; 64];
            radio.random(&mut random);
            self.sae = Some(Sae::new(pwe, &random));
            wipe(&mut random);
            self.phase = Phase::Commit;
        }
        self.ask(now, radio);
    }

    /// Goes on to `phase`, with its first message.
    fn enter(&mut self, phase: Phase, now: u64, radio: &mut dyn Radio) {
        self.phase = phase;
        self.tries = 0;
        self.ask(now, radio);
    }

    /// Sends the message of the phase, once more.
    fn ask(&mut self, now: u64, radio: &mut dyn Radio) {
        let Some(t) = self.target else { return };
        self.tries += 1;
        self.until = now + ANSWER_MS;
        let mut b = [0; 6 + COMMIT + 3 + TOKEN];
        match (&self.phase, &self.sae) {
            (Phase::Commit, Some(s)) => {
                b[..6].copy_from_slice(&[3, 0, 1, 0, if t.hash { 126 } else { 0 }, 0]);
                let n = s.commit(&self.token.0[..self.token.1], t.hash, &mut b[6..]);
                self.manage(frame::AUTH, &b[..6 + n], radio);
            }
            (Phase::Confirm, Some(s)) => {
                b[..6].copy_from_slice(&[3, 0, 2, 0, 0, 0]);
                b[6..6 + sae::CONFIRM].copy_from_slice(&s.confirm(self.tries as u16));
                self.manage(frame::AUTH, &b[..6 + sae::CONFIRM], radio);
            }
            (Phase::Auth, _) => self.manage(frame::AUTH, &[0, 0, 1, 0, 0, 0], radio),
            (Phase::Assoc, _) => self.associate(&t, radio),
            _ => {}
        }
    }

    /// The RSN element of the request, and the RSNX one.
    fn own_elements(t: &Target) -> Kept {
        let mut k = Kept::NONE;
        if t.akm == 0 {
            return k;
        }
        let mut rsn = [0; frame::RSN_LEN];
        let n = Rsn::choose(t.akm, t.pmf, &mut rsn);
        k.b[..n].copy_from_slice(&rsn[..n]);
        k.len = n as u8;
        if t.akm == frame::SAE && t.hash {
            k.b[n..n + 3].copy_from_slice(&[frame::E_RSNX, 1, frame::RSNX_H2E]);
            k.len += 3;
        }
        k
    }

    fn associate(&mut self, t: &Target, radio: &mut dyn Radio) {
        let mut b = [0; 256];
        let mut w = Writer { buf: &mut b, len: 0, full: false };
        let caps = 1u16 | if t.akm != 0 { 0x10 } else { 0 } | (t.bss.short_preamble as u16) << 5 | (t.bss.short_slot as u16) << 10;
        w.put(&caps.to_le_bytes()).put(&[10, 0]).element(frame::E_SSID, t.net.name.get());
        rates(&mut w, t.bss.channel);
        w.put(Station::own_elements(t).get());
        if t.bss.ht {
            ht(&mut w, radio.streams(), t.wide);
        }
        // It says 80 MHz: to an access point that uses these with a card that
        // does not, only 802.11n.
        if t.wide == 80 {
            vht(&mut w, radio.streams());
        }
        if t.bss.qos {
            w.element(frame::E_VENDOR, &[0x00, 0x50, 0xF2, 2, 0, 1, 0]);
        }
        let n = w.len;
        self.manage(frame::ASSOC_REQUEST, &b[..n], radio);
    }

    fn probe(&mut self, name: &Name, to: &Mac, on: u8, radio: &mut dyn Radio) {
        self.seq = self.seq.wrapping_add(1);
        let mut w = Writer::new(&mut self.out, frame::PROBE_REQUEST, 0, to, &self.mac, to, self.seq);
        w.element(frame::E_SSID, name.get());
        rates(&mut w, on);
        if radio.n(on) {
            ht(&mut w, radio.streams(), 20);
        }
        let n = w.len;
        radio.send(&self.out[..n], false);
    }

    /// An empty frame: it says that the station is there, or away.
    fn null(&mut self, away: bool, radio: &mut dyn Radio) {
        let Some(t) = self.target else { return };
        self.seq = self.seq.wrapping_add(1);
        let flags = frame::TO_DS | if away { frame::SLEEP } else { 0 };
        let w = Writer::new(&mut self.out, frame::NULL, flags, &t.bss.bssid, &self.mac, &t.bss.bssid, self.seq);
        let n = w.len;
        radio.send(&self.out[..n], false);
    }

    /// A management frame to the access point, protected if it has to be.
    fn manage(&mut self, kind: u8, body: &[u8], radio: &mut dyn Radio) {
        let Some(t) = self.target else { return };
        self.seq = self.seq.wrapping_add(1);
        let sealed = t.pmf && self.keys.ready() && matches!(kind, frame::DEAUTH | frame::DISASSOC | frame::ACTION);
        let mut w = Writer::new(&mut self.out, kind, 0, &t.bss.bssid, &self.mac, &t.bss.bssid, self.seq);
        if sealed {
            w.put(&[0; ccmp::BEFORE]);
        }
        w.put(body);
        if sealed {
            w.put(&[0; ccmp::AFTER]);
        }
        let (n, full) = (w.len, w.full);
        let Some(head) = Head::parse(&self.out[..n]) else { return };
        if !full && (!sealed || self.keys.seal(&mut self.out[..n], &head, body.len())) {
            radio.send(&self.out[..n], false);
        }
    }

    /// On the access point's channel, not looking around.
    fn here(&self) -> bool {
        self.sweep.channel == 0 || self.sweep.home && self.sweep.until != 0
    }

    pub fn has_room(&self, radio: &dyn Radio) -> bool {
        self.online() && self.here() && radio.has_room()
    }

    /// Sends the Ethernet frame `f`.
    pub fn send(&mut self, f: &[u8], now: u64, radio: &mut dyn Radio) -> bool {
        if !self.has_room(radio) || f.len() < ROOM {
            return false;
        }
        let kind = u16::from_be_bytes([f[12], f[13]]);
        // The keys' own messages are only sent from here.
        if kind < 0x600 || kind == ETHER_EAPOL {
            return false;
        }
        self.spoke = now;
        let to = core::array::from_fn(|i| f[i]);
        let sealed = self.target.is_some_and(|t| t.akm != 0);
        self.transmit(&to, kind, &f[ROOM..], sealed, radio)
    }

    /// Text of type `kind` for `to`, through the access point.
    fn transmit(&mut self, to: &Mac, kind: u16, text: &[u8], sealed: bool, radio: &mut dyn Radio) -> bool {
        let Some(t) = self.target else { return false };
        self.seq = self.seq.wrapping_add(1);
        let k = if t.bss.qos { frame::QOS_DATA } else { frame::DATA };
        let mut w = Writer::new(&mut self.out, k, frame::TO_DS, &t.bss.bssid, &self.mac, to, self.seq);
        if t.bss.qos {
            w.put(&[0, 0]);
        }
        if sealed {
            w.put(&[0; ccmp::BEFORE]);
        }
        w.put(&SNAP).put(&kind.to_be_bytes()).put(text);
        if sealed {
            w.put(&[0; ccmp::AFTER]);
        }
        let (n, full) = (w.len, w.full);
        let Some(head) = Head::parse(&self.out[..n]) else { return false };
        !full && (!sealed || self.keys.seal(&mut self.out[..n], &head, 8 + text.len())) && radio.send(&self.out[..n], true)
    }

    /// Frame `f`, without its checksum, heard on `channel` at `signal` dBm.
    /// What is for the stack goes to `deliver`, as Ethernet has it.
    pub fn receive(&mut self, f: &mut [u8], channel: u8, signal: i8, now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        if f.first() == Some(&frame::BAR) {
            return self.moved(f, now, radio, deliver);
        }
        let Some(h) = Head::parse(f) else { return };
        if h.from == self.mac || f.len() > frame::MAX {
            return;
        }
        let ours = self.target.is_some_and(|t| t.bss.bssid == h.from);
        if ours {
            self.heard = now;
            self.signal += (signal as i32 * 16 - self.signal) / 8;
        }
        if matches!(h.kind, frame::BEACON | frame::PROBE_ANSWER) {
            if let Some(b) = Bss::parse(&h, &f[h.len..], channel, signal, now) {
                self.note(b);
            }
            return;
        }
        if !ours || h.to != self.mac && !is_group(&h.to) {
            return;
        }
        if h.is_data() {
            // From the network to a station, with text in it.
            if h.flags & 3 == frame::FROM_DS && h.kind & 0x40 == 0 && matches!(self.phase, Phase::Shake | Phase::On) {
                self.data(f, &h, now, radio, deliver);
            }
        } else {
            self.management(f, &h, now, radio);
        }
    }

    fn note(&mut self, mut b: Bss) {
        let same = self.seen.iter().position(|s| s.is_some_and(|s| s.bss.bssid == b.bssid));
        // Else the place of the one not heard for the longest time.
        let at = same.unwrap_or_else(|| {
            (0..MAX_SEEN).min_by_key(|&i| self.seen[i].map_or(0, |s| s.bss.seen + 1)).unwrap_or(0)
        });
        let old = self.seen[at].filter(|_| same.is_some());
        if let Some(o) = old.filter(|_| b.name.get().is_empty()) {
            b.name = o.bss.name;
        }
        self.seen[at] = Some(Seen { bss: b, fails: old.map_or(0, |o| o.fails), not_before: old.map_or(0, |o| o.not_before) });
    }

    fn management(&mut self, f: &mut [u8], h: &Head, now: u64, radio: &mut dyn Radio) {
        let Some(t) = self.target else { return };
        let mut end = f.len();
        let mut at = h.len;
        let strong = matches!(h.kind, frame::DEAUTH | frame::DISASSOC | frame::ACTION);
        if h.third != t.bss.bssid || h.fragment != 0 || h.flags & frame::MORE != 0 {
            return;
        }
        if strong && t.pmf && self.keys.ready() {
            if is_group(&h.to) {
                let Some(n) = self.keys.verify(f, h) else { return };
                end = n;
            } else if h.flags & frame::PROTECTED != 0 {
                if self.keys.open(f, h).is_none() {
                    return;
                }
                (at, end) = (h.len + ccmp::BEFORE, end - ccmp::AFTER);
            } else {
                // Not signed: anybody may have sent it. The access point is
                // asked whether it still knows us.
                if h.kind != frame::ACTION && self.query.is_none() && self.online() {
                    let mut id = [0; 2];
                    radio.random(&mut id);
                    self.query = Some((now, 0, u16::from_le_bytes(id)));
                }
                return;
            }
        } else if h.flags & frame::PROTECTED != 0 {
            return;
        }
        let mut body = [0; 512];
        let n = (end - at).min(body.len());
        body[..n].copy_from_slice(&f[at..at + n]);
        let body = &body[..n];
        let word = |i: usize| body.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        match h.kind {
            frame::AUTH if h.to == self.mac => {
                if let (Some(a), Some(n), Some(status)) = (word(0), word(2), word(4)) {
                    self.authenticated(a, n, status, &body[6..], now, radio);
                }
            }
            frame::ASSOC_ANSWER if h.to == self.mac && matches!(self.phase, Phase::Assoc) => {
                let (Some(status), Some(aid)) = (word(2), word(4)) else { return };
                let wait = element(&body[6..], frame::E_TIMEOUT);
                match (status, aid & 0x3FFF, wait) {
                    (0, aid @ 1..=2007, _) => self.associated(aid, now, radio),
                    // It is asking whether an earlier connection of ours is
                    // still there: later.
                    (30, _, Some([3, a, b, _, _])) => {
                        self.until = now + (u16::from_le_bytes([*a, *b]) as u64).clamp(100, 10_000);
                    }
                    _ => self.fail(Why::Refused(status), now, radio),
                }
            }
            frame::DEAUTH | frame::DISASSOC => {
                let reason = word(0).unwrap_or(0);
                let shaking = matches!(self.phase, Phase::Shake) && t.akm != frame::SAE && self.shake.as_ref().is_some_and(|s| s.answered);
                let why = match self.phase {
                    // As when it did not like message 2.
                    Phase::Shake if shaking && matches!(reason, 2 | 14 | 15 | 23) => Why::Password,
                    Phase::On => Why::Lost,
                    _ => Why::Refused(reason),
                };
                if !matches!(self.phase, Phase::Rest(_) | Phase::Look | Phase::Hash(_) | Phase::Tune) {
                    self.fail(why, now, radio);
                }
            }
            frame::ACTION if h.to == self.mac && self.online() => match *body {
                [3, 0, ..] => {
                    if let Some(b) = body.first_chunk() {
                        self.wanted(b, now, radio);
                    }
                }
                [3, 2, a, b, ..] => self.ended(u16::from_le_bytes([a, b]), radio),
                [8, 0, a, b, ..] if t.pmf => self.manage(frame::ACTION, &[8, 1, a, b], radio),
                [8, 1, a, b, ..] if self.query.is_some_and(|q| q.2 == u16::from_le_bytes([a, b])) => self.query = None,
                _ => {}
            },
            _ => {}
        }
    }

    /// An authentication message of the access point.
    fn authenticated(&mut self, kind: u16, n: u16, status: u16, body: &[u8], now: u64, radio: &mut dyn Radio) {
        let Some(t) = self.target else { return };
        match (&self.phase, kind, n, self.sae.as_mut()) {
            (Phase::Auth, 0, 2, _) if status == 0 => self.enter(Phase::Assoc, now, radio),
            (Phase::Auth, 0, 2, _) => self.fail(Why::Refused(status), now, radio),
            (Phase::Commit, 3, 1, Some(s)) => match status {
                // It has many to answer, and wants its token back first.
                76 if self.token.1 == 0 => {
                    let token = body.get(2..).unwrap_or(&[]);
                    let token = if t.hash { frame::elements(token).find(|e| e.0 == frame::E_EXTENDED && e.1.first() == Some(&frame::X_TOKEN)).map_or(&[][..], |e| &e.1[1..]) } else { token };
                    if (1..=TOKEN).contains(&token.len()) {
                        self.token.0[..token.len()].copy_from_slice(token);
                        self.token.1 = token.len();
                        self.enter(Phase::Commit, now, radio);
                    }
                }
                0 | 126 if (status == 126) == t.hash => {
                    // What is not a commit is somebody else's: the timer
                    // sends ours again.
                    if s.committed(body) {
                        self.enter(Phase::Confirm, now, radio);
                    }
                }
                0 | 76 | 126 => {}
                _ => self.fail(Why::Refused(status), now, radio),
            },
            (Phase::Confirm, 3, 2, Some(s)) => {
                if status == 0 && s.confirmed(body) {
                    self.enter(Phase::Assoc, now, radio);
                } else {
                    self.fail(Why::Password, now, radio);
                }
            }
            _ => {}
        }
    }

    fn associated(&mut self, aid: u16, now: u64, radio: &mut dyn Radio) {
        let Some(t) = self.target.as_mut() else { return };
        t.aid = aid;
        let t = *t;
        radio.tune(t.bss.channel, self.peer());
        self.until = now + SHAKE_MS;
        (self.heard, self.spoke) = (now, now);
        let pmk = match (t.akm, &self.sae, self.pmk) {
            (0, ..) => return self.arrived(now),
            (frame::SAE, Some(s), _) => s.pmk,
            (_, _, Some(k)) => k.2,
            _ => return,
        };
        self.sae = None;
        let mut nonce = [0; 32];
        radio.random(&mut nonce);
        let beacon = (t.bss.rsn_raw, t.bss.rsnx_raw);
        self.shake = Some(Handshake::new(t.akm, t.pmf, pmk, t.bss.bssid, self.mac, Station::own_elements(&t), beacon, nonce));
        self.phase = Phase::Shake;
    }

    fn arrived(&mut self, now: u64) {
        self.phase = Phase::On;
        self.until = 0;
        self.error = None;
        self.swept = now;
        let bssid = self.target.map(|t| t.bss.bssid);
        if let Some(s) = self.seen.iter_mut().flatten().find(|s| Some(s.bss.bssid) == bssid) {
            s.fails = 0;
        }
    }

    /// A data frame of the access point.
    fn data(&mut self, f: &mut [u8], h: &Head, now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        let Some(t) = self.target else { return };
        let sealed = h.flags & frame::PROTECTED != 0;
        let whole = h.flags & frame::MORE == 0 && h.fragment == 0;
        let mut opened = Opened { number: 0, key: 0 };
        if t.akm == 0 {
            if sealed {
                return;
            }
        } else if sealed {
            let Some(o) = self.keys.uncover(f, h) else { return };
            opened = o;
            self.sealed |= !is_group(&h.to);
        } else {
            // In the clear only the first handshake comes, in one piece, for
            // us alone, and not once the access point uses the keys.
            let at = h.len;
            if self.sealed || !whole || h.qos.is_some_and(|q| q & 0x80 != 0) || h.to != self.mac || f.get(at..at + 6) != Some(&SNAP) || f[at + 6..].get(..2) != Some(&ETHER_EAPOL.to_be_bytes()) {
                return;
            }
        }
        // Blocks have no pieces, and nothing in the clear on a protected
        // network.
        let lane = h.qos.filter(|_| whole && !is_group(&h.to) && (sealed || t.akm == 0));
        match lane.and_then(|q| self.lanes.iter().position(|l| l.of(q & 0xF))) {
            Some(i) => self.ordered(i, f, h, opened, now, radio, deliver),
            None => self.taken(f, h, opened, now, radio, deliver),
        }
    }

    /// A data frame that was opened, when its turn has come.
    #[allow(clippy::too_many_arguments)]
    fn taken(&mut self, f: &mut [u8], h: &Head, opened: Opened, now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        let sealed = h.flags & frame::PROTECTED != 0;
        let whole = h.flags & frame::MORE == 0 && h.fragment == 0;
        let packed = h.qos.is_some_and(|q| q & 0x80 != 0);
        let (mut at, mut end) = (h.len, f.len());
        if sealed {
            if !self.keys.count(h, &opened) {
                return;
            }
            (at, end) = (at + ccmp::BEFORE, end - ccmp::AFTER);
        }
        let from = h.third;
        if !whole {
            // Pieces are for one station, and not packed.
            if !is_group(&h.to) && !packed {
                self.pieces(&f[at..end], h, opened, now);
                if h.flags & frame::MORE == 0 && self.pieces.next != 0 {
                    self.pieces.next = 0;
                    let end = ROOM + self.pieces.len;
                    let (to, from) = (self.pieces.to, self.pieces.from);
                    // Out of `self` while it is read: at most 2.3 KiB.
                    let mut buf = self.pieces.buf;
                    self.frame(&mut buf[..end], ROOM, &to, &from, sealed, now, radio, deliver);
                }
            }
            return;
        }
        if !packed {
            return self.frame(&mut f[..end], at, &h.to, &from, sealed, now, radio, deliver);
        }
        // Several frames in one, for this station. Flipping the bit that says
        // so must not make one frame look like several (CVE-2020-24588): the
        // first would then be for the address that starts any other frame.
        if is_group(&h.to) || f[at..end].starts_with(&SNAP) {
            return;
        }
        while let Some(head) = f[at..end].first_chunk::<14>() {
            let (to, from): (Mac, Mac) = (core::array::from_fn(|i| head[i]), core::array::from_fn(|i| head[6 + i]));
            let len = u16::from_be_bytes([head[12], head[13]]) as usize;
            if at + 14 + len > end {
                return;
            }
            if to == self.mac || is_group(&to) {
                self.frame(&mut f[..at + 14 + len], at + 14, &to, &from, sealed, now, radio, deliver);
            }
            if self.target.is_none() {
                return;
            }
            at = (at + (14 + len).next_multiple_of(4)).min(end);
        }
    }

    /// One more piece of a frame: it goes on the last one only if it is of
    /// the same frame, under the same key, with the next number.
    fn pieces(&mut self, text: &[u8], h: &Head, o: Opened, now: u64) {
        let p = &mut self.pieces;
        if h.fragment == 0 {
            (p.seq, p.qos, p.len, p.until, p.to, p.from) = (h.seq, h.qos, 0, now + 1000, h.to, h.third);
        } else {
            let next = Opened { number: p.last.number + (o.key != 0) as u64, key: p.last.key };
            if p.next != h.fragment || p.seq != h.seq || p.qos != h.qos || o != next || now > p.until {
                p.next = 0;
                return;
            }
        }
        let Some(to) = p.buf.get_mut(ROOM + p.len..ROOM + p.len + text.len()) else {
            p.next = 0;
            return;
        };
        to.copy_from_slice(text);
        p.len += text.len();
        p.last = o;
        p.next = (h.fragment + 1) & 0xF;
    }

    /// One frame's text, from `at` on in `f`: for the stack, or a message of
    /// the handshake. `at` has room for an Ethernet header before it.
    #[allow(clippy::too_many_arguments)]
    fn frame(&mut self, f: &mut [u8], at: usize, to: &Mac, from: &Mac, sealed: bool, now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        let Some(head) = f[at..].first_chunk::<8>() else { return };
        if head[..6] != SNAP {
            return;
        }
        let kind = u16::from_be_bytes([head[6], head[7]]);
        if kind == ETHER_EAPOL {
            if *to == self.mac {
                self.shaken(&f[at + 8..], sealed, now, radio);
            }
            return;
        }
        let start = at + 8 - ROOM;
        // An access point repeats what a station says to all, to itself too:
        // the stack would take that for another machine with its address.
        if !self.online() || *from == self.mac || f.len() - start > crate::net::FRAME {
            return;
        }
        f[start..start + 6].copy_from_slice(to);
        f[start + 6..start + 12].copy_from_slice(from);
        f[start + 12..at + 8].copy_from_slice(&kind.to_be_bytes());
        deliver(&f[start..]);
    }

    /// A message of the handshake.
    fn shaken(&mut self, m: &[u8], sealed: bool, now: u64, radio: &mut dyn Radio) {
        let (Some(t), Some(s)) = (self.target, self.shake.as_mut()) else { return };
        let mut out = [0; ANSWER];
        match s.receive(m, &mut out) {
            Said::Nothing => {}
            Said::Downgrade => self.fail(Why::Fake, now, radio),
            Said::Answer(n) => {
                // As it came: an access point whose keys are not in yet
                // cannot read a protected answer.
                self.transmit(&t.bss.bssid, ETHER_EAPOL, &out[..n], sealed, radio);
                let mut nonce = [0; 32];
                radio.random(&mut nonce);
                let Some(s) = self.shake.as_mut() else { return };
                if s.install(&mut self.keys, nonce).is_none() {
                    return self.fail(Why::Fake, now, radio);
                }
                if self.keys.ready() && matches!(self.phase, Phase::Shake) {
                    self.arrived(now);
                }
            }
        }
    }
}

fn rates(w: &mut Writer, channel: u8) {
    if channel > frame::LAST_2GHZ {
        w.element(frame::E_RATES, &ALL_RATES[4..]);
        return;
    }
    w.element(frame::E_RATES, &ALL_RATES[..8]).element(frame::E_MORE_RATES, &ALL_RATES[8..]);
}

/// What the station has of 802.11n: these streams, 20 MHz or also 40, short
/// guard interval.
fn ht(w: &mut Writer, streams: usize, wide: u8) {
    let mut e = [0; 26];
    e[0] = if wide > 20 { 0x6E } else { 0x2C };
    e[2] = 0x1B;
    e[3..3 + streams.min(4)].fill(0xFF);
    w.element(frame::E_HT, &e);
}

/// And of 802.11ac: 80 MHz with a short guard interval, frames of 3895 bytes,
/// 64 KiB of them at once, and the ten speeds of each stream.
fn vht(w: &mut Writer, streams: usize) {
    let map = if streams > 1 { 0xFA } else { 0xFE };
    w.element(frame::E_VHT, &[0x20, 0, 0x80, 0x31, map, 0xFF, 0, 0, map, 0xFF, 0, 0]);
}

#[cfg(test)]
pub mod tests;
