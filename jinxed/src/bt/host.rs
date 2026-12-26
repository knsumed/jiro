//! The whole of Bluetooth but the wires: starts the adapter, looks for
//! devices when the user asks, pairs with the one they choose, and goes back
//! to those paired whenever they show up. It eats events and data, leaves
//! commands and data for the driver, and asks for the rest through `World`.
//!
//! Each link goes through the same steps: it is made; the device proves that
//! it has the key both know (or a new one is made, when the user pairs); the
//! link is encrypted, and its key's length is checked; only then is anything
//! of an input device opened, or heard.

use core::fmt::Write;

use super::bonds::{self, Bond, Descriptors};
use super::hci::{self, Command, Told};
use super::l2cap::{self, psm, Channels, Event, State as Channel, Welcome};
use super::smp::{Act, Fault, Keys, Pairing, Port};
use super::{avdtp, avrcp, bytes, firmware, gatt, le16, sdp, toolbox, turned, Addr, Class, Kind, Packet, DESC_MAX};
use crate::settings::Name;
use lang::key;

mod sound;
mod talk;
pub use sound::Heard;

/// Links at once.
const LINKS: usize = 4;
/// Devices found that are shown.
const SEEN: usize = 16;
/// Packets waiting to be sent, and the longest.
const OUTS: usize = 16;
const OUT: usize = l2cap::MTU as usize + 4;
/// A packet for the adapter: its first bytes, and a piece of one.
pub const ACL_MAX: usize = 4 + 1024;

/// How long (ms) each thing may take.
const COMMAND_MS: u64 = 5_000;
const SEARCH_MS: u64 = 20_000;
const CALL_MS: u64 = 20_000;
const SECURE_MS: u64 = 15_000;
const PAIR_MS: u64 = 60_000;
const SETUP_MS: u64 = 20_000;
const END_MS: u64 = 3_000;
/// How long a device that called may take to open its channels itself.
const THEIR_TURN_MS: u64 = 1_500;

/// Data that comes before the event that explains it (they take different ways
/// over USB): kept for so long, and no more than so many packets.
const EARLY_MS: u64 = 500;
const EARLY: usize = 6;
/// Longer ones are not sent so early.
const EARLY_MAX: usize = 64;

/// The room it needs besides itself. All zeros is ready to use.
pub struct Room {
    descriptors: Descriptors,
    joined: [[u8; l2cap::LONGEST]; LINKS],
    /// The report map or the descriptor as it comes.
    answers: [[u8; sdp::ANSWER]; LINKS],
    out: [[u8; OUT]; OUTS],
    early: [[u8; EARLY_MAX]; EARLY],
}

/// What it asks of the rest of jinxed.
pub trait World {
    fn random(&mut self, out: &mut [u8]);
    /// An input device with report descriptor `desc`; `keys`: what it types
    /// is taken. Its number, if jinxed has a use for it.
    fn attach(&mut self, desc: &[u8], class: Class, keys: bool, name: &str) -> Option<u8>;
    fn report(&mut self, input: u8, report: &[u8]);
    fn detach(&mut self, input: u8);
    /// A button of headphones, or their volume.
    fn pressed(&mut self, what: avrcp::Said);
    fn log(&mut self, line: core::fmt::Arguments);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Starting,
    On,
    /// It stopped answering, or is not one jinxed can use.
    Dead,
}

/// What the user has to do, or say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// Type these digits on the device.
    Type(u32),
    /// Does the device show these digits? (`Order::Answer`)
    Compare(u32),
    /// Nothing can be compared: go on? (`Order::Answer`)
    NoCode,
}

/// What the user wants. Devices are named by their numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    On(bool),
    Search,
    Pair(u16),
    Connect(u16),
    Disconnect(u16),
    Forget(u16),
    Answer(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Found,
    Pairing,
    Paired,
    Connecting,
    Connected,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Found => key!("not paired"),
            Status::Pairing => key!("pairing"),
            Status::Paired => key!("paired"),
            Status::Connecting => key!("connecting"),
            Status::Connected => key!("connected"),
        }
    }
}

/// A device as the user sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: u16,
    /// Its name, or its address when it has none.
    pub name: Name,
    pub class: Class,
    pub status: Status,
    pub percent: Option<u8>,
}

pub const DEVICES: usize = bonds::MAX + SEEN;

/// All there is to show.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub state: State,
    pub searching: bool,
    pub devices: [Option<Device>; DEVICES],
    pub question: Option<(Name, Question)>,
    /// The last thing that happened, to which device.
    pub note: Option<(Name, &'static str)>,
    /// The headphones the sound may go to.
    pub plays: Option<Name>,
}

#[derive(Clone, Copy)]
struct Seen {
    id: u16,
    told: Told,
    /// Its name was asked for.
    asked: bool,
}

/// A link being made.
#[derive(Clone, Copy)]
struct Call {
    id: u16,
    addr: Addr,
    class: Class,
    name: Name,
    pair: bool,
    /// The user asked for it: told when it does not work.
    asked: bool,
    since: u64,
    given_up: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Pairing, or proving who it is.
    Securing,
    /// Finding out what the device has, and opening it.
    Setup,
    Ready,
    Ending,
}

struct Link {
    handle: u16,
    le: bool,
    id: u16,
    addr: Addr,
    class: Class,
    name: Name,
    stage: Stage,
    since: u64,
    /// The user pairs with it now.
    pair: bool,
    by_them: bool,
    encrypted: bool,
    /// Encrypted, with a key long enough that both know.
    secured: bool,
    /// The classic key just made, until the link is secured.
    keys: Option<Keys>,
    /// The user said yes to a device that shows no code.
    allowed: bool,
    peer_io: u8,
    tries: u8,
    joiner: l2cap::Joiner,
    /// Pieces the adapter has and has not sent yet.
    in_flight: u16,
    smp: Option<Pairing>,
    gatt: gatt::Client,
    channels: Channels,
    sdp: sdp::Client,
    input: Option<u8>,
    /// For headphones.
    audio: Option<sound::Audio>,
}

impl Link {
    /// The channel a classic device's others follow.
    fn main(&self) -> u16 {
        if self.audio.is_some() { psm::AVDTP } else { psm::HID_CONTROL }
    }

    /// Nobody opened that one yet, and it is not being found out what it is.
    fn asks_nothing(&self) -> bool {
        self.channels.of(self.main()).is_none() && !self.channels.all.iter().any(|c| c.state != Channel::Free && c.psm == psm::SDP && !c.by_them)
    }
}

/// The adapter's buffers for one kind of link: how long, how many there
/// are, how many are free.
#[derive(Clone, Copy, Default)]
struct Pool {
    len: u16,
    all: u16,
    free: u16,
}

/// Packets on their way out.
struct Outbox {
    /// Their link, how long they are, how much of it is gone; in the order
    /// they were given. Their bytes are at `place` in the room.
    all: [Option<Out>; OUTS],
    pools: [Pool; 2],
}

#[derive(Clone, Copy)]
struct Out {
    handle: u16,
    le: bool,
    place: usize,
    len: usize,
    sent: usize,
    /// Sound: everything else goes first.
    sound: bool,
}

impl Outbox {
    /// Queues `data` for channel `cid` of a link. What there is no room for
    /// is lost: the device asks again, or is given up.
    fn send(&mut self, room: &mut [[u8; OUT]; OUTS], handle: u16, le: bool, cid: u16, data: &[u8]) {
        self.queue(room, handle, le, cid, data, false);
    }

    fn queue(&mut self, room: &mut [[u8; OUT]; OUTS], handle: u16, le: bool, cid: u16, data: &[u8], sound: bool) {
        let len = 4 + data.len();
        let Some(end) = self.all.iter().position(|o| o.is_none()).filter(|_| len <= OUT) else { return };
        let taken = |p: usize| self.all.iter().flatten().any(|o| o.place == p);
        let Some(place) = (0..OUTS).find(|&p| !taken(p)) else { return };
        let b = &mut room[place];
        b[..2].copy_from_slice(&(data.len() as u16).to_le_bytes());
        b[2..4].copy_from_slice(&cid.to_le_bytes());
        b[4..len].copy_from_slice(data);
        self.all[end] = Some(Out { handle, le, place, len, sent: 0, sound });
        // Before the sound that waits; a packet begun ends first.
        let waits = |o: &Option<Out>| o.is_some_and(|o| o.sound && o.handle == handle && o.sent == 0);
        if let Some(first) = self.all[..end].iter().position(waits).filter(|_| !sound) {
            self.all[first..=end].rotate_right(1);
        }
    }

    /// Packets of link `l` that have not left the PC or the adapter.
    fn waiting(&self, l: &Link) -> usize {
        let queued = self.all.iter().flatten().filter(|o| o.sound && o.handle == l.handle).count();
        queued + (l.in_flight as usize * self.pools[0].len as usize).div_ceil(OUT)
    }

    fn drop_link(&mut self, handle: u16) {
        self.remove(|o| o.handle == handle);
    }

    fn remove(&mut self, gone: impl Fn(&Out) -> bool) {
        let mut n = 0;
        for i in 0..OUTS {
            if let Some(o) = self.all[i].take().filter(|o| !gone(o)) {
                self.all[n] = Some(o);
                n += 1;
            }
        }
    }

    /// The pool a link's packets go through: LE ones share the other's when
    /// the adapter has none for them.
    fn pool(&mut self, le: bool) -> &mut Pool {
        let i = (le && self.pools[1].len > 0) as usize;
        &mut self.pools[i]
    }
}

/// What a pairing sends and draws, for the link it is on.
struct Wire<'a> {
    out: &'a mut Outbox,
    room: &'a mut [[u8; OUT]; OUTS],
    handle: u16,
    world: &'a mut dyn World,
}

impl Port for Wire<'_> {
    fn send(&mut self, pdu: &[u8]) {
        self.out.send(self.room, self.handle, true, l2cap::SMP, pdu);
    }

    fn random(&mut self, out: &mut [u8]) {
        self.world.random(out);
    }
}

/// Tries to go back to a paired device that failed, and when the next is.
#[derive(Clone, Copy, Default)]
struct Patience {
    fails: u32,
    until: u64,
    /// The user ended its link: left alone until they want it again.
    away: bool,
    /// To be called once, after the start (a classic one).
    call: bool,
}

pub struct Host {
    room: &'static mut Room,
    pub state: State,
    now: u64,
    /// The adapter's own address.
    us: Addr,
    /// It knows classic and LE links.
    does: (bool, bool),
    commands: [Command; 32],
    first: usize,
    count: usize,
    credits: u8,
    /// A command has no answer yet: since when, and since when nothing at
    /// all was heard.
    waits: Option<(u64, u64)>,
    /// The second half of the start is on its way.
    halfway: bool,
    /// The microphone of a headset, while it is on; when a program last
    /// listened, and when it is tried again.
    talk: Option<talk::Talk>,
    listened: Option<u64>,
    not_before: u64,
    /// What the driver can carry; and whether the adapter leaves voice alone
    /// that is mSBC.
    roads: talk::Roads,
    clear: bool,
    out: Outbox,
    links: [Option<Link>; LINKS],
    /// The packets in `Room::early`: how long, and since when; first come,
    /// first.
    early: [(usize, u64); EARLY],
    earlies: usize,
    seen: [Option<Seen>; SEEN],
    pub bonds: [Option<Bond>; bonds::MAX],
    patience: [Patience; bonds::MAX],
    last_id: u16,
    call: Option<Call>,
    search_until: u64,
    inquiry: bool,
    /// A name was asked for.
    naming: bool,
    /// The LE scan now: 0 none, 1 for paired devices, 2 for all.
    scan: u8,
    question: Option<(u16, Name, Question)>,
    note: Option<(Name, &'static str)>,
    /// Bluetooth is wanted on; that, or the bonds, changed since `saved`.
    pub on: bool,
    unsaved: bool,
    changed: bool,
}

impl Host {
    /// `text`: the file of the paired devices.
    pub fn new(room: &'static mut Room, text: &str) -> Host {
        let mut bonds = [None; bonds::MAX];
        let on = bonds::read(text, &mut bonds, &mut room.descriptors);
        let mut h = Host {
            room,
            state: State::Off,
            now: 0,
            us: Addr::default(),
            does: (false, false),
            commands: [Command::default(); 32],
            first: 0,
            count: 0,
            credits: 1,
            waits: None,
            halfway: false,
            talk: None,
            listened: None,
            not_before: 0,
            roads: talk::Roads::default(),
            clear: false,
            out: Outbox { all: [None; OUTS], pools: [Pool::default(); 2] },
            links: [const { None }; LINKS],
            early: [(0, 0); EARLY],
            earlies: 0,
            seen: [None; SEEN],
            bonds,
            patience: [Patience::default(); bonds::MAX],
            last_id: 0,
            call: None,
            search_until: 0,
            inquiry: false,
            naming: false,
            scan: 0,
            question: None,
            note: None,
            on,
            unsaved: false,
            changed: true,
        };
        for i in 0..bonds::MAX {
            let id = h.next_id();
            h.bonds[i].iter_mut().for_each(|b| b.id = id);
        }
        h
    }

    /// The numbers of devices go up: what the user means is never another
    /// one that took its place meanwhile.
    fn next_id(&mut self) -> u16 {
        self.last_id = self.last_id % u16::MAX + 1;
        self.last_id
    }

    /// The file of the paired devices, if it changed since the last call.
    pub fn unsaved(&mut self) -> bool {
        core::mem::take(&mut self.unsaved)
    }

    pub fn write(&self, out: &mut dyn Write) -> core::fmt::Result {
        bonds::write(self.on, &self.bonds, &self.room.descriptors, out)
    }

    /// The file was not written: the user is told, and it is not lost until
    /// the PC is turned off.
    pub fn not_saved(&mut self) {
        self.say(Name::EMPTY, key!("not saved: the disk said no"));
    }

    /// `unsaved` or `changed` has something to say.
    pub fn wants_care(&self) -> bool {
        self.unsaved || self.changed
    }

    /// Something the user sees changed since the last call.
    pub fn changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }

    // ---- What goes to the adapter.

    fn command(&mut self, opcode: u16, parts: &[&[u8]]) {
        // Never full with an adapter that answers: `tick` gives up another.
        if self.count < self.commands.len() {
            self.commands[(self.first + self.count) % self.commands.len()] = hci::command(opcode, parts);
            self.count += 1;
        }
    }

    /// The next command, once the adapter takes one.
    pub fn next_command(&mut self) -> Option<Command> {
        if self.count == 0 || self.credits == 0 || self.state == State::Dead {
            return None;
        }
        let c = self.commands[self.first];
        self.commands[self.first] = Command::default();
        self.first = (self.first + 1) % self.commands.len();
        (self.count, self.credits) = (self.count - 1, self.credits - 1);
        self.waits = Some((self.now, self.now));
        Some(c)
    }

    /// The next piece of data for the adapter, in `b`.
    pub fn next_data(&mut self, b: &mut [u8; ACL_MAX]) -> Option<usize> {
        for i in 0..OUTS {
            let o = self.out.all[i]?;
            // In turn for each link.
            // The adapter's last buffer is not for sound.
            let pool = self.out.pool(o.le);
            let least = (o.sound && pool.all > 1) as u16;
            if pool.free <= least || self.out.all[..i].iter().flatten().any(|p| p.handle == o.handle) {
                continue;
            }
            let pool = self.out.pool(o.le);
            let n = (o.len - o.sent).min(pool.len as usize).min(ACL_MAX - 4);
            pool.free -= 1;
            let piece = (o.sent > 0) as u16;
            b[..2].copy_from_slice(&(o.handle | piece << 12).to_le_bytes());
            b[2..4].copy_from_slice(&(n as u16).to_le_bytes());
            b[4..4 + n].copy_from_slice(&self.room.out[o.place][o.sent..o.sent + n]);
            if let Some(l) = self.links.iter_mut().flatten().find(|l| l.handle == o.handle) {
                l.in_flight += 1;
            }
            self.out.all[i].iter_mut().for_each(|o| o.sent += n);
            self.out.remove(|o| o.sent == o.len);
            return Some(4 + n);
        }
        None
    }

    // ---- Start and stop.

    /// Starts the adapter from nothing, or stops it.
    pub fn set(&mut self, on: bool, w: &mut dyn World) {
        for i in 0..LINKS {
            self.gone(i, w);
        }
        self.out.all = [None; OUTS];
        self.earlies = 0;
        (self.first, self.count, self.credits, self.waits) = (0, 0, 1, None);
        (self.call, self.question, self.search_until) = (None, None, 0);
        (self.inquiry, self.naming, self.scan) = (false, false, 0);
        self.seen = [None; SEEN];
        self.changed = true;
        self.halfway = false;
        (self.talk, self.not_before) = (None, 0);
        self.command(hci::RESET, &[]);
        self.state = State::Off;
        if on {
            self.state = State::Starting;
            for c in [hci::LOCAL_VERSION, hci::BD_ADDR, hci::LOCAL_FEATURES, hci::BUFFER_SIZE] {
                self.command(c, &[]);
            }
        }
    }

    /// The second half, now that the adapter said what it can do.
    fn start_more(&mut self) {
        self.halfway = true;
        let (classic, le) = self.does;
        // Every event but those nobody asked for.
        self.command(hci::EVENT_MASK, &[&[0xFF, 0xFF, 0xFB, 0xFF, 0x07, 0xF8, 0xBF, 0x3D]]);
        if classic {
            self.command(hci::SIMPLE_PAIRING_MODE, &[&[1]]);
            self.command(hci::SECURE_CONNECTIONS_HOST, &[&[1]]);
            // Answers with a name and a strength.
            self.command(hci::INQUIRY_MODE, &[&[2]]);
            // A computer, on a desk, with sound to give, and that one can
            // talk to: some headsets only tell a phone of their microphone.
            self.command(hci::CLASS_OF_DEVICE, &[&[0x04, 0x01, 0x68]]);
            // Links may rest, and change who leads.
            self.command(hci::DEFAULT_LINK_POLICY, &[&[5, 0]]);
            self.listen();
        }
        if le {
            self.command(hci::LE_HOST, &[&[1, 0]]);
            self.command(hci::LE_EVENT_MASK, &[&[0x1F, 0, 0, 0, 0, 0, 0, 0]]);
            self.command(hci::LE_BUFFER_SIZE, &[]);
        }
    }

    /// Paired classic devices may call; nobody ever finds this PC.
    fn listen(&mut self) {
        let any = self.bonds.iter().flatten().any(|b| !b.addr.is_le());
        self.command(hci::SCAN_ENABLE, &[&[if any { 2 } else { 0 }]]);
    }

    fn die(&mut self, why: &'static str, w: &mut dyn World) {
        w.log(format_args!("bluetooth: {}", why));
        for i in 0..LINKS {
            self.gone(i, w);
        }
        (self.call, self.question, self.count) = (None, None, 0);
        self.state = State::Dead;
        self.say(Name::EMPTY, why);
    }

    /// The adapter was taken out, or sends what no adapter does.
    pub fn broken(&mut self, w: &mut dyn World) {
        if self.state != State::Dead {
            self.die(key!("the adapter does not answer"), w);
        }
    }

    /// It is being given its firmware (`firmware`): nothing is sent yet.
    pub fn prepare(&mut self) {
        self.state = State::Starting;
        self.changed = true;
    }

    /// That did not work.
    pub fn bare(&mut self, why: firmware::Fault, w: &mut dyn World) {
        use firmware::{Fault::*, FileName};
        let (name, why) = match why {
            Missing(f) => (f, key!("this firmware file is missing")),
            Damaged(f) => (f, key!("this firmware file is damaged")),
            Refused => (FileName::default(), key!("the adapter refuses its firmware")),
            Silent => (FileName::default(), key!("the adapter does not answer")),
            Unknown => (FileName::default(), key!("this adapter needs a firmware arcane does not have")),
        };
        let name = Name::new(core::str::from_utf8(&name).unwrap_or(""));
        if !name.as_str().is_empty() {
            w.log(format_args!("bluetooth: no firmware {}", name.as_str()));
        }
        self.die(why, w);
        self.say(name, why);
    }

    fn say(&mut self, name: Name, what: &'static str) {
        self.note = Some((name, what));
        self.changed = true;
    }

    // ---- What the user wants.

    /// Does it, or says why not. `strong`: jinxed has good random numbers.
    pub fn order(&mut self, o: Order, strong: bool, w: &mut dyn World) -> Result<(), &'static str> {
        self.changed = true;
        if let Order::On(on) = o {
            if on != self.on || self.state == State::Dead {
                (self.on, self.unsaved, self.note) = (on, true, None);
                self.set(on, w);
            }
            return Ok(());
        }
        if self.state != State::On {
            return Err(key!("bluetooth is off"));
        }
        let paired = |h: &Host, id| h.bonds.iter().position(|b| b.is_some_and(|b| b.id == id)).ok_or(key!("no such device"));
        match o {
            Order::On(_) => {}
            Order::Search => {
                self.search_until = self.now + SEARCH_MS;
                self.note = None;
                // Those that answered before and are not there any more.
                self.seen = [None; SEEN];
            }
            Order::Pair(id) => {
                if paired(self, id).is_ok() {
                    return Err(key!("it is paired already"));
                }
                let s = self.seen.iter().flatten().find(|s| s.id == id).copied().ok_or(key!("no such device"))?;
                if self.call.is_some() || self.question.is_some() || self.links.iter().flatten().any(|l| l.pair) {
                    return Err(key!("something else is being connected"));
                }
                if self.bonds.iter().all(|b| b.is_some()) {
                    return Err(key!("too many paired devices: forget one"));
                }
                if self.links.iter().all(|l| l.is_some()) {
                    return Err(key!("too many devices are connected"));
                }
                if !strong {
                    return Err(key!("not enough random numbers yet: type or move the mouse a little"));
                }
                self.note = None;
                let class = s.told.class.unwrap_or_default();
                self.dial(Call { id, addr: s.told.addr, class, name: self.shown(s.told.name, s.told.addr), pair: true, asked: true, since: self.now, given_up: false });
            }
            Order::Connect(id) => {
                let i = paired(self, id)?;
                if self.links.iter().flatten().any(|l| l.id == id) {
                    return Ok(());
                }
                self.patience[i] = Patience::default();
                self.note = None;
                if self.call.is_some_and(|c| c.id != id) {
                    return Err(key!("something else is being connected"));
                }
                match self.bonds[i] {
                    Some(b) if !b.addr.is_le() => self.dial_bond(i, None, true),
                    // It is heard when it says that it is there.
                    Some(b) => self.say(b.name, key!("press one of its keys or buttons, to wake it up")),
                    None => {}
                }
            }
            Order::Disconnect(id) => {
                let i = paired(self, id)?;
                self.patience[i].away = true;
                self.hang_up(id, hci::USER_ENDED);
            }
            Order::Forget(id) => {
                let i = paired(self, id)?;
                self.hang_up(id, hci::USER_ENDED);
                self.bonds[i].iter_mut().for_each(|b| b.forget());
                (self.bonds[i], self.patience[i]) = (None, Patience::default());
                self.unsaved = true;
                self.listen();
            }
            Order::Answer(yes) => self.answer(yes, w),
        }
        Ok(())
    }

    fn answer(&mut self, yes: bool, w: &mut dyn World) {
        let Some((id, name, q)) = self.question.filter(|q| !matches!(q.2, Question::Type(_)) || !yes) else { return };
        self.question = None;
        let Some(i) = self.links.iter().position(|l| l.as_ref().is_some_and(|l| l.id == id && l.pair)) else { return };
        let Some(l) = self.links[i].as_mut() else { return };
        l.allowed |= yes && q == Question::NoCode;
        if !yes {
            self.say(name, key!("not paired"));
        }
        if let Some(mut p) = self.links[i].as_mut().and_then(|l| l.smp.take()) {
            let act = self.wired(i, w, |port| if yes { p.answer(true, port) } else { p.fail(Fault::Refused, port) });
            self.act(i, p, act, w);
        } else if let Some(l) = &self.links[i] {
            let addr = l.addr.bytes;
            self.command(if yes { hci::CONFIRM } else { hci::DO_NOT_CONFIRM }, &[&addr]);
            if !yes {
                self.end(i, hci::AUTHENTICATION_FAILED);
            }
        }
    }

    fn hang_up(&mut self, id: u16, why: u8) {
        if let Some(i) = self.links.iter().position(|l| l.as_ref().is_some_and(|l| l.id == id)) {
            self.end(i, why);
        }
        if self.call.is_some_and(|c| c.id == id) {
            self.give_up_call();
        }
    }

    // ---- Links are made.

    fn shown(&self, name: Name, addr: Addr) -> Name {
        if !name.as_str().is_empty() {
            return name;
        }
        let mut t = crate::settings::draw::Buf::<20>::new();
        let _ = write!(t, "{}", addr);
        Name::new(t.as_str())
    }

    fn dial_bond(&mut self, i: usize, at: Option<Addr>, asked: bool) {
        let Some(b) = self.bonds[i].filter(|_| self.call.is_none() && self.links.iter().any(|l| l.is_none())) else { return };
        let name = self.shown(b.name, b.addr);
        self.dial(Call { id: b.id, addr: at.unwrap_or(b.addr), class: b.class, name, pair: false, asked, since: self.now, given_up: false });
    }

    fn dial(&mut self, c: Call) {
        self.call = Some(c);
        self.changed = true;
        self.quiet();
        self.search_until = 0;
        let addr = c.addr.bytes;
        if c.addr.is_le() {
            let kind = [(c.addr.kind == Kind::Random) as u8];
            // Every 60 ms for 30; no list; then a link of 7.5 to 15 ms that
            // is lost after 2 s.
            self.command(hci::LE_CREATE_CONNECTION, &[&[0x60, 0, 0x30, 0, 0], &kind, &addr, &[0, 6, 0, 12, 0, 0, 0, 200, 0, 0, 0, 0, 0]]);
        } else {
            self.command(hci::CREATE_CONNECTION, &[&addr, &[0x18, 0xCC, 2, 0, 0, 0, 1]]);
        }
    }

    fn give_up_call(&mut self) {
        let Some(c) = self.call.as_mut().filter(|c| !c.given_up) else { return };
        (c.given_up, c.since) = (true, self.now);
        let addr = c.addr;
        if addr.is_le() {
            self.command(hci::LE_CREATE_CONNECTION_CANCEL, &[]);
        } else {
            self.command(hci::CREATE_CONNECTION_CANCEL, &[&addr.bytes]);
        }
    }

    fn call_failed(&mut self) {
        let Some(c) = self.call.take() else { return };
        self.changed = true;
        if c.asked {
            self.say(c.name, key!("it does not answer"));
        }
        self.failed(c.id);
    }

    /// Paired device `id` could not be reached, or did not stay: the next try
    /// is later each time.
    fn failed(&mut self, id: u16) {
        if let Some(i) = self.bonds.iter().position(|b| b.is_some_and(|b| b.id == id)) {
            let p = &mut self.patience[i];
            p.until = self.now + (1000 << p.fails.min(6));
            p.fails += 1;
        }
    }

    /// No search on the radio: a link is about to be made.
    fn quiet(&mut self) {
        if core::mem::take(&mut self.inquiry) {
            self.command(hci::INQUIRY_CANCEL, &[]);
        }
        if core::mem::take(&mut self.scan) != 0 {
            self.command(hci::LE_SCAN_ENABLE, &[&[0, 0]]);
        }
    }

    /// A link is there: to the device that was called, or that called.
    fn linked(&mut self, handle: u16, addr: Addr, w: &mut dyn World) {
        let called = self.call.filter(|c| c.addr == addr);
        if called.is_some() {
            self.call = None;
        }
        let bond = self.bonds.iter().flatten().find(|b| b.addr == addr).copied();
        let who = match (called, bond) {
            (Some(c), _) if !c.given_up => Some((c.id, c.class, c.name, c.pair, false)),
            (None, Some(b)) if !addr.is_le() => Some((b.id, b.class, self.shown(b.name, b.addr), false, true)),
            _ => None,
        };
        let place = self.links.iter().position(|l| l.is_none());
        let (Some((id, class, name, pair, by_them)), Some(i)) = (who, place) else {
            self.command(hci::DISCONNECT, &[&handle.to_le_bytes(), &[hci::USER_ENDED]]);
            return;
        };
        self.links[i] = Some(Link {
            handle,
            le: addr.is_le(),
            id,
            addr,
            class,
            name,
            stage: Stage::Securing,
            since: self.now,
            pair,
            by_them,
            encrypted: false,
            secured: false,
            keys: None,
            allowed: false,
            peer_io: 0,
            tries: 0,
            joiner: l2cap::Joiner::default(),
            in_flight: 0,
            smp: None,
            gatt: gatt::Client::default(),
            channels: Channels::default(),
            sdp: sdp::Client::default(),
            input: None,
            audio: (class == Class::Audio).then(Default::default),
        });
        self.changed = true;
        if !addr.is_le() {
            self.command(hci::AUTHENTICATE, &[&handle.to_le_bytes()]);
        } else if pair {
            let (us, now) = (self.us, self.now);
            let p = self.wired(i, w, |port| Pairing::new(us, addr, now, port));
            self.act(i, p, Act::Nothing, w);
        } else if let Some(b) = self.bonds.iter().flatten().find(|b| b.id == id).copied() {
            self.encrypt(handle, &b.key, b.ediv, &b.rand);
        }
    }

    fn encrypt(&mut self, handle: u16, key: &toolbox::Key, ediv: u16, rand: &[u8; 8]) {
        self.command(hci::LE_START_ENCRYPTION, &[&handle.to_le_bytes(), rand, &ediv.to_le_bytes(), &turned(*key)]);
    }

    /// Calls `f` with what a pairing on link `i` sends through.
    fn wired<R>(&mut self, i: usize, world: &mut dyn World, f: impl FnOnce(&mut dyn Port) -> R) -> R {
        let handle = self.links[i].as_ref().map_or(0, |l| l.handle);
        f(&mut Wire { out: &mut self.out, room: &mut self.room.out, handle, world })
    }

    /// Does what pairing `p` on link `i` asks for, and puts it back.
    fn act(&mut self, i: usize, mut p: Pairing, mut act: Act, w: &mut dyn World) {
        loop {
            let Some(l) = self.links[i].as_mut() else { return };
            let (id, name, handle, class) = (l.id, l.name, l.handle, l.class);
            let mut ask = |q| self.question = Some((id, name, q));
            match act {
                Act::Nothing => break,
                Act::Show(n) => ask(Question::Type(n)),
                Act::Compare(n) => ask(Question::Compare(n)),
                // What it could type is not taken: nothing to be afraid of.
                Act::NoCode if class.is_harmless() => {
                    act = self.wired(i, w, |port| p.answer(true, port));
                    continue;
                }
                Act::NoCode => ask(Question::NoCode),
                Act::Encrypt(key) => {
                    self.question = None;
                    self.encrypt(handle, &key, 0, &[0; 8]);
                }
                Act::Done(keys) => {
                    self.bond(i, keys, w);
                    return;
                }
                Act::Failed(why) => {
                    self.not_paired(i, match why {
                        Fault::WrongCode => key!("not paired: the code was wrong"),
                        Fault::Unsafe => key!("not paired: it does not pair safely"),
                        Fault::ShortKey => key!("not paired: its keys are too short to be safe"),
                        Fault::Refused => key!("not paired"),
                        Fault::Theirs => key!("not paired: the device said no"),
                        Fault::TooSlow => key!("not paired: it took too long"),
                    });
                    return;
                }
            }
            self.changed = true;
            break;
        }
        if let Some(l) = self.links[i].as_mut() {
            l.smp = Some(p);
        }
    }

    // ---- Links are secured, used and ended.

    fn not_paired(&mut self, i: usize, why: &'static str) {
        let Some(l) = &self.links[i] else { return };
        let name = l.name;
        self.question = None;
        self.say(name, why);
        self.end(i, hci::AUTHENTICATION_FAILED);
    }

    /// Asks the adapter to end link `i`: `gone` does the rest.
    fn end(&mut self, i: usize, why: u8) {
        let now = self.now;
        let Some(l) = self.links[i].as_mut().filter(|l| l.stage != Stage::Ending) else { return };
        (l.stage, l.since, l.smp) = (Stage::Ending, now, None);
        let (handle, id) = (l.handle, l.id);
        self.drop_question(id);
        self.changed = true;
        self.command(hci::DISCONNECT, &[&handle.to_le_bytes(), &[why]]);
    }

    fn drop_question(&mut self, id: u16) {
        if self.question.is_some_and(|q| q.0 == id) {
            self.question = None;
        }
    }

    /// Link `i` is no more.
    fn gone(&mut self, i: usize, w: &mut dyn World) {
        let Some(l) = self.links[i].take() else { return };
        self.changed = true;
        self.talk.take_if(|t| t.is_with(l.handle));
        if let Some(n) = l.input {
            w.detach(n);
        }
        self.out.drop_link(l.handle);
        self.out.pool(l.le).free += l.in_flight;
        self.drop_question(l.id);
        if l.pair && l.stage == Stage::Securing {
            self.say(l.name, key!("not paired: the device went away"));
        }
        if let Some(b) = self.bonds.iter().position(|b| b.is_some_and(|b| b.id == l.id)) {
            if l.input.is_some() || l.audio.is_some_and(|a| a.player.is_some()) {
                self.patience[b].fails = 0;
            }
            self.failed(l.id);
        }
    }

    /// The device on link `i` was paired, and gave `keys`: it is kept.
    fn bond(&mut self, i: usize, keys: Keys, w: &mut dyn World) {
        let Some(l) = &self.links[i] else { return };
        let trusted = keys.authenticated || l.allowed;
        // Only a mouse or headphones are let in with nothing said, and never
        // type. And nobody takes the place of a device paired before.
        if !trusted && !l.class.is_harmless() || self.bonds.iter().flatten().any(|b| b.addr == keys.identity) {
            return self.not_paired(i, key!("not paired: it does not pair safely"));
        }
        let Some(place) = self.bonds.iter().position(|b| b.is_none()) else {
            return self.not_paired(i, key!("too many paired devices: forget one"));
        };
        let bond = Bond {
            id: l.id,
            addr: keys.identity,
            class: l.class,
            name: l.name,
            key: keys.ltk,
            ediv: keys.ediv,
            rand: keys.rand,
            secure: keys.secure,
            authenticated: keys.authenticated,
            keys: trusted,
            irk: keys.irk,
            desc: 0,
        };
        w.log(format_args!(
            "bluetooth: paired with {} ({}{}{})",
            bond.addr,
            if bond.secure { "P-256" } else { "old keys" },
            if bond.authenticated { ", code checked" } else { ", no code" },
            if bond.keys { "" } else { ", its keys are ignored" }
        ));
        (self.bonds[place], self.patience[place]) = (Some(bond), Patience::default());
        self.unsaved = true;
        for s in &mut self.seen {
            if s.is_some_and(|s| s.id == bond.id) {
                *s = None;
            }
        }
        self.say(bond.name, key!("paired"));
        if !bond.addr.is_le() {
            self.listen();
        }
        self.links[i].iter_mut().for_each(|l| l.pair = false);
        self.secured(i, w);
    }

    /// The link is encrypted with a key both have, and long enough: only now
    /// is the device asked what it is.
    fn secured(&mut self, i: usize, w: &mut dyn World) {
        let (now, room) = (self.now, &mut *self.room);
        let Some(l) = self.links[i].as_mut() else { return };
        (l.secured, l.stage, l.since) = (true, Stage::Setup, now);
        let (out, handle, le) = (&mut self.out, l.handle, l.le);
        if le {
            l.gatt.start(&mut |p| out.send(&mut room.out, handle, true, l2cap::ATT, p));
            return;
        }
        let mut send = |cid, p: &[u8]| out.send(&mut room.out, handle, false, cid, p);
        l.channels.release(&mut send);
        let known = self.bonds.iter().flatten().any(|b| b.id == l.id && b.desc > 0);
        if !known {
            l.channels.connect(psm::SDP, &mut send);
        } else if !l.by_them {
            l.channels.connect(l.main(), &mut send);
        }
        self.maybe_ready(i, w);
    }

    /// A classic input device is there once both its channels are open, and
    /// what it sends is known.
    fn maybe_ready(&mut self, i: usize, w: &mut dyn World) {
        let Some(l) = self.links[i].as_ref().filter(|l| l.stage == Stage::Setup && !l.le) else { return };
        let open = |p| l.channels.of(p).is_some_and(|c| l.channels.all[c].state == Channel::Open);
        let Some(b) = self.bonds.iter().position(|b| b.is_some_and(|b| b.id == l.id && b.desc > 0)) else { return };
        if !open(psm::HID_CONTROL) || !open(psm::HID_INTERRUPT) {
            return;
        }
        let Some(bond) = self.bonds[b] else { return };
        let input = w.attach(&self.room.descriptors[b][..bond.desc.min(DESC_MAX)], bond.class, bond.keys, bond.name.as_str());
        self.ready(i, input);
    }

    /// Its reports are known: `input` is what takes them, if anything does.
    fn ready(&mut self, i: usize, input: Option<u8>) {
        if input.is_none() {
            return self.no_use(i);
        }
        self.links[i].iter_mut().for_each(|l| l.input = input);
        self.up(i);
    }

    /// The device on link `i` does what it is for.
    fn up(&mut self, i: usize) {
        let now = self.now;
        let Some(l) = self.links[i].as_mut() else { return };
        self.changed = true;
        (l.stage, l.since) = (Stage::Ready, now);
        if let Some(b) = self.bonds.iter().position(|b| b.is_some_and(|b| b.id == l.id)) {
            self.patience[b] = Patience::default();
        }
    }

    /// The device has nothing jinxed can read, or play to: left alone from
    /// now on.
    fn no_use(&mut self, i: usize) {
        let Some(l) = &self.links[i] else { return };
        let (id, name) = (l.id, l.name);
        self.say(name, if l.audio.is_some() { key!("arcane cannot play to it") } else { key!("arcane cannot read what it sends") });
        if let Some(b) = self.bonds.iter().position(|b| b.is_some_and(|b| b.id == id)) {
            self.patience[b].away = true;
        }
        self.end(i, hci::USER_ENDED);
    }

    /// Report `id` for an input: a keyboard's lights, or (`feature`) what a
    /// touchpad is to do.
    pub fn tell(&mut self, input: u8, feature: bool, id: u8, report: &[u8]) {
        let Some(l) = self.links.iter_mut().flatten().find(|l| l.input == Some(input) && l.stage == Stage::Ready) else { return };
        let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
        if l.le {
            l.gatt.write(feature, id, report, &mut |p| out.send(room, handle, true, l2cap::ATT, p));
        } else if let Some(c) = l.channels.of(if feature { psm::HID_CONTROL } else { psm::HID_INTERRUPT }).map(|c| l.channels.all[c]).filter(|c| c.state == Channel::Open) {
            // An output report, or SET_REPORT; its number only if it has one.
            let (number, kind) = ([id], [if feature { 0x53 } else { 0xA2 }]);
            let p = Packet::<16>::of(&[&kind, if id != 0 { &number } else { &[] }, report]);
            out.send(room, handle, false, c.theirs, &p);
        }
    }

    // ---- What the adapter says.

    fn link(&self, handle: u16) -> Option<usize> {
        self.links.iter().position(|l| l.as_ref().is_some_and(|l| l.handle == handle))
    }

    /// The classic link to the device with these bytes.
    fn link_to(&self, addr: [u8; 6]) -> Option<usize> {
        self.links.iter().position(|l| l.as_ref().is_some_and(|l| !l.le && l.addr.bytes == addr && l.stage != Stage::Ending))
    }

    /// The same, if the user pairs with it now.
    fn pairing_with(&self, addr: [u8; 6]) -> Option<usize> {
        self.link_to(addr).filter(|&i| self.links[i].as_ref().is_some_and(|l| l.pair))
    }

    /// One whole event.
    pub fn event(&mut self, b: &[u8], w: &mut dyn World) {
        let (Some(&code), Some(p)) = (b.first(), b.get(2..)) else { return };
        // The answer may be behind many of these, but not for ever.
        if let Some((_, heard)) = &mut self.waits {
            *heard = self.now;
        }
        // Whatever is cut short is left alone.
        let _ = match code {
            0x0E | 0x0F => self.answered(code == 0x0F, p, w),
            _ if self.state != State::On => None,
            _ => self.told(code, p, w),
        };
        // It may explain what came before it.
        if matches!(code, 0x03 | 0x08 | 0x3E) {
            for k in 0..core::mem::take(&mut self.earlies) {
                let ((n, since), packet) = (self.early[k], self.room.early[k]);
                if self.now.saturating_sub(since) <= EARLY_MS {
                    self.heard(&packet[..n], since, w);
                }
            }
        }
    }

    /// Whether data for this link comes before the event that says that it
    /// is there, or that it is encrypted now.
    fn too_early(&self, handle: u16) -> bool {
        self.link(handle).is_none_or(|i| self.links[i].as_ref().and_then(|l| l.smp.as_ref()).is_some_and(|p| p.encrypting()))
    }

    /// An answer to a command: `early` if it only says that it was begun.
    fn answered(&mut self, early: bool, p: &[u8], w: &mut dyn World) -> Option<()> {
        let (credits, opcode, status) = if early { (*p.get(1)?, le16(p, 2)?, *p.first()?) } else { (*p.first()?, le16(p, 1)?, p.get(3).copied().unwrap_or(0)) };
        self.credits = credits.min(1);
        if opcode == 0 {
            return None;
        }
        self.waits = None;
        let begun = matches!(opcode, hci::RESET | hci::LOCAL_VERSION | hci::BD_ADDR | hci::LOCAL_FEATURES | hci::BUFFER_SIZE);
        if status != 0 && begun && self.state == State::Starting {
            self.die(key!("the adapter does not answer"), w);
            return None;
        }
        match opcode {
            hci::LOCAL_VERSION if status == 0 => {
                w.log(format_args!("bluetooth: version {}, made by company {}", p.get(4)?, le16(p, 8)?));
            }
            hci::BD_ADDR if status == 0 => {
                self.us = Addr { kind: Kind::Public, bytes: bytes(p, 4)? };
                if self.us.bytes == [0; 6] {
                    self.die(key!("this adapter needs a firmware arcane does not have"), w);
                }
            }
            hci::LOCAL_FEATURES if status == 0 => {
                let f: [u8; 8] = bytes(p, 4)?;
                // Classic only with secure simple pairing (2.1, of 2007).
                // Transparent data, and links that say again what was lost.
                self.clear = f[2] & 0x08 != 0 && f[3] & 0x80 != 0;
                self.does = (f[4] & 0x20 == 0 && f[6] & 0x08 != 0, f[4] & 0x40 != 0);
            }
            hci::BUFFER_SIZE if status == 0 => self.out.pools[0] = Pool { len: le16(p, 4)?, all: le16(p, 7)?, free: le16(p, 7)? },
            hci::LE_BUFFER_SIZE if status == 0 => self.out.pools[1] = Pool { len: le16(p, 4)?, all: *p.get(6)? as u16, free: *p.get(6)? as u16 },
            hci::SIMPLE_PAIRING_MODE if status != 0 => self.does.0 = false,
            hci::CREATE_CONNECTION if status != 0 && self.call.is_some_and(|c| !c.addr.is_le()) => self.call_failed(),
            hci::LE_CREATE_CONNECTION if status != 0 && self.call.is_some_and(|c| c.addr.is_le()) => self.call_failed(),
            hci::INQUIRY if status != 0 => self.inquiry = false,
            hci::SYNCHRONOUS_CONNECTION if status != 0 => self.link_refused(status, w),
            hci::REMOTE_NAME if status != 0 => self.naming = false,
            hci::KEY_SIZE => self.key_size(self.link(le16(p, 4)?)?, status == 0 && *p.get(6)? == 16, w),
            _ => {}
        }
        if self.state == State::Starting && self.count == 0 {
            if !self.halfway {
                self.start_more();
            } else {
                self.started(w);
            }
        }
        None
    }

    fn started(&mut self, w: &mut dyn World) {
        if self.does == (false, false) || self.out.pools[0].len == 0 && self.out.pools[1].len == 0 {
            return self.die(key!("this adapter is too old"), w);
        }
        self.state = State::On;
        self.changed = true;
        for (p, b) in self.patience.iter_mut().zip(&self.bonds) {
            *p = Patience { call: b.is_some_and(|b| !b.addr.is_le()), ..Patience::default() };
        }
        let ways = match self.does {
            (true, true) => "classic and LE",
            (true, false) => "classic only",
            _ => "LE only",
        };
        w.log(format_args!("bluetooth: on, {}, {} paired", ways, self.bonds.iter().flatten().count()));
    }

    /// Any other event, once started.
    fn told(&mut self, code: u8, p: &[u8], w: &mut dyn World) -> Option<()> {
        let addr = |at| bytes::<6>(p, at);
        match code {
            // Inquiry: done, or one device.
            0x01 => self.inquiry = false,
            0x02 | 0x22 | 0x2F => self.found(hci::found(code, p)?),
            // A link: made, asked for, lost.
            0x03 => {
                let (status, handle, addr) = (*p.first()?, le16(p, 1)?, Addr { kind: Kind::Classic, bytes: addr(3)? });
                if status == 0 {
                    self.new_link(handle, addr, w);
                } else if self.call.is_some_and(|c| c.addr == addr) {
                    self.call_failed();
                }
            }
            0x04 => {
                let (from, kind) = (addr(0)?, *p.get(9)?);
                let known = self.bonds.iter().flatten().any(|b| b.addr == Addr { kind: Kind::Classic, bytes: from });
                let room = self.link_to(from).is_none() && self.links.iter().any(|l| l.is_none());
                if known && room && kind == 1 {
                    // It becomes the one that follows.
                    self.command(hci::ACCEPT_CONNECTION, &[&from, &[0]]);
                } else {
                    self.command(hci::REJECT_CONNECTION, &[&from, &[hci::REFUSED_ADDRESS]]);
                }
            }
            0x05 if *p.first()? == 0 && self.link_ended(le16(p, 1)?) => {}
            0x2C => self.link_came(p, w)?,
            0x05 if *p.first()? == 0 => self.gone(self.link(le16(p, 1)?)?, w),
            0x06 => self.authenticated(*p.first()?, self.link(le16(p, 1)?)?),
            0x07 => {
                self.naming = false;
                let (status, addr) = (*p.first()?, addr(1)?);
                let name = if status == 0 { hci::name(p.get(7..)?) } else { Name::EMPTY };
                let s = self.seen.iter_mut().flatten().find(|s| s.told.addr == Addr { kind: Kind::Classic, bytes: addr })?;
                s.told.name = name;
                self.changed = true;
            }
            0x08 => self.encryption(*p.first()?, self.link(le16(p, 1)?)?, *p.get(3)?, w),
            // It starts to encrypt anew.
            0x30 if *p.first()? != 0 => self.end(self.link(le16(p, 1)?)?, hci::AUTHENTICATION_FAILED),
            // Something broke in the adapter: all from the start.
            0x10 => self.set(true, w),
            0x13 => {
                for h in p.get(1..)?.chunks_exact(4).take(p[0] as usize) {
                    let i = self.link(le16(h, 0)? & 0xFFF);
                    if let Some(l) = i.and_then(|i| self.links[i].as_mut()) {
                        // No more than it was given.
                        let n = le16(h, 2)?.min(l.in_flight);
                        l.in_flight -= n;
                        self.out.pool(l.le).free += n;
                    }
                }
            }
            // An old PIN is no protection at all.
            0x16 => {
                let a = addr(0)?;
                self.command(hci::NO_PIN, &[&a]);
                self.not_paired(self.pairing_with(a)?, key!("not paired: it does not pair safely"));
            }
            0x17 => {
                let a = addr(0)?;
                let bond = self.bonds.iter().flatten().find(|b| b.addr == Addr { kind: Kind::Classic, bytes: a }).copied();
                match bond.filter(|_| self.link_to(a).is_some()) {
                    Some(b) => self.command(hci::LINK_KEY, &[&a, &b.key]),
                    None => self.command(hci::NO_LINK_KEY, &[&a]),
                }
            }
            0x18 => self.link_key(addr(0)?, bytes(p, 6)?, *p.get(22)?),
            0x31 => {
                let a = addr(0)?;
                if self.pairing_with(a).is_some() {
                    // A screen with yes and no; nothing by another way; keep
                    // the key, and protect from someone in the middle.
                    self.command(hci::IO_CAPABILITY, &[&a, &[1, 0, 5]]);
                } else {
                    self.command(hci::NO_IO_CAPABILITY, &[&a, &[hci::PAIRING_NOT_ALLOWED]]);
                }
            }
            0x32 => {
                let i = self.pairing_with(addr(0)?)?;
                self.links[i].as_mut()?.peer_io = *p.get(6)?;
            }
            0x33 => {
                let (a, n) = (addr(0)?, u32::from_le_bytes(bytes(p, 6)?));
                let Some(i) = self.pairing_with(a) else {
                    self.command(hci::DO_NOT_CONFIRM, &[&a]);
                    return None;
                };
                let l = self.links[i].as_ref()?;
                let (id, name, compare) = (l.id, l.name, l.peer_io == 1);
                // What it could type is not taken: nothing to ask.
                if !compare && l.class.is_harmless() {
                    self.command(hci::CONFIRM, &[&a]);
                } else {
                    self.question = Some((id, name, if compare { Question::Compare(n % 1_000_000) } else { Question::NoCode }));
                    self.changed = true;
                }
            }
            0x34 => self.command(hci::NO_PASSKEY, &[&addr(0)?]),
            0x35 => self.command(hci::NO_OOB, &[&addr(0)?]),
            0x36 if *p.first()? != 0 => {
                let i = self.pairing_with(addr(1)?)?;
                self.not_paired(i, if p[0] == hci::AUTHENTICATION_FAILED { key!("not paired: the code was wrong") } else { key!("not paired: the device said no") });
            }
            0x3B => {
                let (i, n) = (self.pairing_with(addr(0)?)?, u32::from_le_bytes(bytes(p, 6)?));
                let l = self.links[i].as_ref()?;
                self.question = Some((l.id, l.name, Question::Type(n % 1_000_000)));
                self.changed = true;
            }
            0x3E => match p.first()? {
                1 => {
                    let kind = if *p.get(5)? & 1 == 0 { Kind::Public } else { Kind::Random };
                    let (status, handle, addr) = (*p.get(1)?, le16(p, 2)?, Addr { kind, bytes: addr(6)? });
                    if status == 0 {
                        self.new_link(handle, addr, w);
                    } else if self.call.is_some_and(|c| c.addr.is_le()) {
                        self.call_failed();
                    }
                }
                2 => hci::advertised(&p[1..], |t| self.found(t)),
                // The key of a link made the other way round: never made.
                5 => self.command(hci::LE_NO_LONG_TERM_KEY, &[&bytes::<2>(p, 1)?]),
                _ => {}
            },
            _ => {}
        }
        None
    }

    fn new_link(&mut self, handle: u16, addr: Addr, w: &mut dyn World) {
        // A number that is taken: the one before is gone.
        if let Some(i) = self.link(handle) {
            self.gone(i, w);
        }
        self.linked(handle, addr, w);
    }

    /// A device was heard.
    fn found(&mut self, t: Told) {
        let known = self.bonds.iter().position(|b| {
            b.is_some_and(|b| b.addr == t.addr || t.addr.is_resolvable() && b.irk != [0; 16] && toolbox::resolves(&b.irk, &t.addr.bytes))
        });
        if let Some(i) = known {
            let p = &self.patience[i];
            let id = self.bonds[i].map(|b| b.id);
            let linked = self.links.iter().flatten().any(|l| Some(l.id) == id);
            if t.addr.is_le() && t.open && !linked && !p.away && p.until <= self.now {
                self.dial_bond(i, Some(t.addr), false);
            }
            return;
        }
        if self.search_until <= self.now {
            return;
        }
        if let Some(s) = self.seen.iter_mut().flatten().find(|s| s.told.addr == t.addr) {
            s.told.strength = t.strength;
            if t.class.is_some_and(|c| Some(c) != s.told.class) || !t.name.as_str().is_empty() && t.name != s.told.name {
                s.told.class = t.class.or(s.told.class);
                if !t.name.as_str().is_empty() {
                    s.told.name = t.name;
                }
                self.changed = true;
            }
            return;
        }
        if t.class.is_none() || !t.open {
            return;
        }
        // The nearest ones, when there are too many.
        let place = (0..SEEN).min_by_key(|&i| self.seen[i].map_or(i16::MIN, |s| s.told.strength as i16)).unwrap_or(0);
        if self.seen[place].is_some_and(|s| s.told.strength >= t.strength || self.call.is_some_and(|c| c.id == s.id)) {
            return;
        }
        let id = self.next_id();
        self.seen[place] = Some(Seen { id, told: t, asked: false });
        self.changed = true;
    }

    /// A classic device proved that it has the key, or not.
    fn authenticated(&mut self, status: u8, i: usize) {
        /// Both began at once: again, a few times.
        const COLLISIONS: [u8; 2] = [0x23, 0x2A];
        let Some(l) = self.links[i].as_mut().filter(|l| !l.le && l.stage == Stage::Securing) else { return };
        let (handle, name, pair) = (l.handle.to_le_bytes(), l.name, l.pair);
        if status == 0 {
            self.command(hci::ENCRYPT, &[&handle, &[1]]);
        } else if COLLISIONS.contains(&status) && l.tries < 3 {
            l.tries += 1;
            self.command(hci::AUTHENTICATE, &[&handle]);
        } else if pair {
            self.not_paired(i, key!("not paired: the device said no"));
        } else {
            self.lost_key(i, name);
        }
    }

    /// A paired device does not have the key any more, or is another one
    /// with its address: arcane never pairs again on its own.
    fn lost_key(&mut self, i: usize, name: Name) {
        self.say(name, key!("it lost the key of this PC: forget it and pair again"));
        self.end(i, hci::AUTHENTICATION_FAILED);
    }

    /// The key a classic pairing made (its type: 7.7.24).
    fn link_key(&mut self, a: [u8; 6], key: toolbox::Key, kind: u8) {
        let Some(i) = self.pairing_with(a) else {
            // Nobody asked for one: whoever is there may not stay.
            if let Some(i) = self.link_to(a) {
                self.end(i, hci::AUTHENTICATION_FAILED);
            }
            return;
        };
        let (secure, authenticated) = match kind {
            4 => (false, false),
            5 => (false, true),
            7 => (true, false),
            8 => (true, true),
            // From a PIN, or the debug key everyone has.
            _ => return self.not_paired(i, key!("not paired: it does not pair safely")),
        };
        if let Some(l) = self.links[i].as_mut() {
            l.keys = Some(Keys { ltk: key, secure, authenticated, identity: l.addr, ..Keys::default() });
        }
        self.question = None;
        self.changed = true;
    }

    fn encryption(&mut self, status: u8, i: usize, how: u8, w: &mut dyn World) {
        let Some(l) = self.links[i].as_mut().filter(|l| l.stage != Stage::Ending) else { return };
        let on = status == 0 && how != 0;
        let (handle, name, le, was) = (l.handle, l.name, l.le, l.encrypted);
        l.encrypted = on;
        if let Some(mut p) = l.smp.take() {
            let act = self.wired(i, w, |port| p.encrypted(on, port));
            return self.act(i, p, act, w);
        }
        if !on {
            // It was, and is not any more: not one more key is heard.
            return if was || l.pair { self.end(i, hci::AUTHENTICATION_FAILED) } else { self.lost_key(i, name) };
        }
        if was {
            return;
        }
        if le {
            return self.secured(i, w);
        }
        // A key of P-256 goes with the newer cipher: an older one means that
        // someone made the link weaker.
        let secure = l.keys.map(|k| k.secure).or(self.bonds.iter().flatten().find(|b| b.id == l.id).map(|b| b.secure));
        if secure == Some(true) && how != 2 {
            return self.end(i, hci::AUTHENTICATION_FAILED);
        }
        self.command(hci::KEY_SIZE, &[&handle.to_le_bytes()]);
    }

    /// The length of a classic link's key: `long` if it is the longest. One
    /// in between can make both sides take a short one, and guess it.
    fn key_size(&mut self, i: usize, long: bool, w: &mut dyn World) {
        let Some(l) = self.links[i].as_mut().filter(|l| !l.le && l.encrypted && !l.secured && l.stage == Stage::Securing) else { return };
        if !long {
            return self.not_paired(i, key!("its keys are too short to be safe"));
        }
        match l.keys.take() {
            Some(k) => self.bond(i, k, w),
            None if l.pair => self.end(i, hci::AUTHENTICATION_FAILED),
            None => self.secured(i, w),
        }
    }

    // ---- What the devices say.

    /// One whole packet of data.
    pub fn data(&mut self, b: &[u8], w: &mut dyn World) {
        self.heard(b, self.now, w);
    }

    /// The same, that came at `since`.
    fn heard(&mut self, b: &[u8], since: u64, w: &mut dyn World) {
        let (Some(first), Some(n)) = (le16(b, 0), le16(b, 2)) else { return };
        if self.state == State::On && self.too_early(first & 0xFFF) {
            if let Some(place) = self.room.early.get_mut(self.earlies).and_then(|p| p.get_mut(..b.len())) {
                place.copy_from_slice(b);
                self.early[self.earlies] = (b.len(), since);
                self.earlies += 1;
            }
            return;
        }
        let (Some(i), Some(data)) = (self.link(first & 0xFFF), b.get(4..4 + n as usize)) else { return };
        let Some(l) = self.links[i].as_mut().filter(|l| l.stage != Stage::Ending) else { return };
        let joined = &mut self.room.joined[i];
        let Some((cid, n)) = l.joiner.add(joined, first >> 12 & 3 != 1, data) else { return };
        let mut packet = [0; l2cap::LONGEST];
        packet[..n].copy_from_slice(&joined[4..4 + n]);
        let packet = &packet[..n];
        match (l.le, cid) {
            (true, l2cap::ATT) => self.att(i, packet, w),
            (true, l2cap::LE_SIGNALS) => {
                let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                let t = l2cap::le_signal(packet, &mut |cid, p| out.send(room, handle, true, cid, p));
                // One that asks without end does not fill the queue.
                if let Some(t) = t.filter(|_| self.count < 8) {
                    let [min, max, latency, lost] = t.0.map(u16::to_le_bytes);
                    self.command(hci::LE_CONNECTION_UPDATE, &[&handle.to_le_bytes(), &min, &max, &latency, &lost, &[0; 4]]);
                }
            }
            (true, l2cap::SMP) => {
                // Nothing to say to one that wants to pair by itself.
                let (encrypted, now) = (l.encrypted, self.now);
                if let Some(mut p) = l.smp.take() {
                    let act = self.wired(i, w, |port| p.receive(packet, encrypted, now, port));
                    self.act(i, p, act, w);
                }
            }
            (false, l2cap::SIGNALS) => self.signals(i, packet, w),
            (false, _) => self.channel(i, cid, packet, w),
            _ => {}
        }
    }

    fn att(&mut self, i: usize, packet: &[u8], w: &mut dyn World) {
        let room = &mut *self.room;
        let Some(l) = self.links[i].as_mut() else { return };
        let (out, handle, before) = (&mut self.out, l.handle, l.gatt.percent);
        let got = l.gatt.receive(packet, &mut room.answers[i][..DESC_MAX], &mut |p| out.send(&mut room.out, handle, true, l2cap::ATT, p));
        self.changed |= before != l.gatt.percent;
        match got {
            gatt::Got::Nothing => {}
            gatt::Got::Ready(n) => {
                let Some(b) = self.bonds.iter().flatten().find(|b| b.id == l.id) else { return };
                let input = w.attach(&room.answers[i][..n], b.class, b.keys, b.name.as_str());
                self.ready(i, input);
            }
            gatt::Got::Failed => self.no_use(i),
            gatt::Got::Report(id, value) => {
                if let Some(n) = l.input.filter(|_| l.stage == Stage::Ready) {
                    let number = [id];
                    w.report(n, &Packet::<264>::of(&[if id != 0 { &number } else { &[] }, value]));
                }
            }
        }
    }

    fn signals(&mut self, i: usize, packet: &[u8], w: &mut dyn World) {
        let Some(l) = self.links[i].as_mut() else { return };
        let (secured, audio, lines) = (l.secured, l.audio.is_some(), l.channels.of(psm::RFCOMM).is_some());
        // A device may open its own channels only, and nothing before the
        // link is safe.
        let welcome = |p| match p {
            psm::HID_CONTROL | psm::HID_INTERRUPT if audio => Welcome::No,
            psm::SDP | psm::AVDTP | psm::AVCTP | psm::RFCOMM if !audio => Welcome::No,
            psm::RFCOMM if lines => Welcome::No,
            psm::HID_CONTROL | psm::HID_INTERRUPT | psm::SDP | psm::AVDTP | psm::AVCTP | psm::RFCOMM => {
                if secured { Welcome::Yes } else { Welcome::Later }
            }
            _ => Welcome::No,
        };
        let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
        let mut events = [None; 8];
        let mut n = 0;
        l.channels.receive(packet, welcome, &mut |cid, p| out.send(room, handle, false, cid, p), |e| {
            if let Some(place) = events.get_mut(n) {
                (*place, n) = (Some(e), n + 1);
            }
        });
        for e in events.into_iter().flatten() {
            self.channel_event(i, e, w);
        }
    }

    fn channel_event(&mut self, i: usize, e: Event, w: &mut dyn World) {
        let Some(l) = self.links[i].as_mut().filter(|l| l.stage != Stage::Ending) else { return };
        let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
        let mut send = |cid, p: &[u8]| out.send(room, handle, false, cid, p);
        match e {
            Event::Open(c) => {
                let l2cap::Channel { psm, theirs, by_them, .. } = l.channels.all[c];
                if psm == psm::SDP {
                    // One of theirs is for their questions.
                    if !by_them {
                        l.sdp.start(match l.audio {
                            Some(_) if l.stage == Stage::Ready => sdp::Want::Headset,
                            Some(_) => sdp::Want::Sink,
                            None => sdp::Want::Descriptor,
                        }, &mut |p| send(theirs, p));
                    }
                    return;
                }
                if l.audio.is_some() {
                    return self.audio_open(i, c, w);
                }
                if psm == psm::HID_CONTROL && !l.channels.all[c].by_them && l.channels.of(psm::HID_INTERRUPT).is_none() {
                    l.channels.connect(psm::HID_INTERRUPT, &mut send);
                }
                self.maybe_ready(i, w);
            }
            Event::Closed(c) if l.channels.all[c].psm == psm::SDP => {
                if l.channels.all[c].by_them {
                    return;
                }
                let known = self.bonds.iter().flatten().any(|b| b.id == l.id && b.desc > 0);
                if !known {
                    self.no_use(i);
                }
            }
            // An input device that closes one of its channels leaves.
            Event::Closed(c) => {
                if !self.audio_closed(i, c) {
                    self.end(i, hci::USER_ENDED);
                }
            }
        }
    }

    /// Data in a channel a signal opened.
    fn channel(&mut self, i: usize, cid: u16, packet: &[u8], w: &mut dyn World) {
        /// Before an input report.
        const INPUT: u8 = 0xA1;
        let Some(l) = self.links[i].as_mut().filter(|l| l.secured) else { return };
        let Some(c) = l.channels.with(cid) else { return };
        match (l.channels.all[c].psm, packet) {
            (psm::HID_INTERRUPT, [INPUT, report @ ..]) => {
                if let Some(n) = l.input.filter(|_| l.stage == Stage::Ready) {
                    w.report(n, report);
                }
            }
            (psm::SDP, _) if !l.channels.all[c].by_them => {
                let (out, room, handle, theirs) = (&mut self.out, &mut *self.room, l.handle, l.channels.all[c].theirs);
                let got = l.sdp.receive(packet, &mut room.answers[i], &mut |p| out.send(&mut room.out, handle, false, theirs, p));
                // What is kept of it: its descriptor, or its version.
                let version;
                let kept = match got {
                    sdp::Got::More => return,
                    sdp::Got::Descriptor(r) => Some(&room.answers[i][r]),
                    sdp::Got::Sink(v) => {
                        version = v.to_be_bytes();
                        Some(&version[..])
                    }
                    sdp::Got::Nothing if l.sdp.want != sdp::Want::Headset => None,
                    sdp::Got::Headset(_) | sdp::Got::Nothing => {
                        l.channels.close(c, &mut |cid, p| out.send(&mut room.out, handle, false, cid, p));
                        return self.headset_found(i, if let sdp::Got::Headset(n) = got { Some(n) } else { None });
                    }
                };
                match (kept, self.bonds.iter().position(|b| b.is_some_and(|b| b.id == l.id))) {
                    (Some(kept), Some(b)) => {
                        room.descriptors[b][..kept.len()].copy_from_slice(kept);
                        self.bonds[b].iter_mut().for_each(|b| b.desc = kept.len());
                        self.unsaved = true;
                        let mut send = |cid, p: &[u8]| out.send(&mut room.out, handle, false, cid, p);
                        l.channels.close(c, &mut send);
                        if l.channels.of(l.main()).is_none() {
                            l.channels.connect(l.main(), &mut send);
                        }
                        self.maybe_ready(i, w);
                    }
                    _ => self.no_use(i),
                }
            }
            _ => self.audio_data(i, c, packet, w),
        }
    }

    // ---- Time passes.

    /// From the timer.
    pub fn tick(&mut self, now: u64, w: &mut dyn World) {
        self.now = now;
        let deaf = self.waits.is_some_and(|(sent, heard)| now.saturating_sub(heard) > COMMAND_MS || now.saturating_sub(sent) > 6 * COMMAND_MS);
        if deaf && self.state != State::Dead {
            return self.die(key!("the adapter does not answer"), w);
        }
        if self.state != State::On {
            return;
        }
        if self.earlies > 0 && now.saturating_sub(self.early[self.earlies - 1].1) > EARLY_MS {
            self.earlies = 0;
        }
        for i in 0..LINKS {
            if let Some(mut p) = self.links[i].as_mut().and_then(|l| l.smp.take()) {
                let act = self.wired(i, w, |port| p.step(now, port));
                self.act(i, p, act, w);
            }
            self.link_tick(i, w);
            self.audio_tick(i);
        }
        if let Some(c) = self.call {
            let since = now.saturating_sub(c.since);
            if c.given_up && since > END_MS {
                self.call_failed();
            } else if !c.given_up && since > CALL_MS {
                self.give_up_call();
            }
        }
        if self.search_until != 0 && self.search_until <= now {
            self.search_until = 0;
            self.changed = true;
        }
        if self.count == 0 {
            self.look(now);
        }
    }

    fn link_tick(&mut self, i: usize, w: &mut dyn World) {
        let Some(l) = self.links[i].as_mut() else { return };
        let since = self.now.saturating_sub(l.since);
        match l.stage {
            Stage::Securing if since > if l.pair { PAIR_MS } else { SECURE_MS } => {
                if l.pair {
                    self.not_paired(i, key!("not paired: it took too long"));
                } else {
                    self.end(i, hci::AUTHENTICATION_FAILED);
                }
            }
            Stage::Setup if since > SETUP_MS => {
                let name = l.name;
                self.say(name, key!("it does not answer"));
                self.end(i, hci::USER_ENDED);
            }
            // It called, but leaves the rest to this PC.
            Stage::Setup if !l.le && l.by_them && since > THEIR_TURN_MS && l.asks_nothing() => {
                let (out, room, handle) = (&mut self.out, &mut self.room.out, l.handle);
                l.channels.connect(l.main(), &mut |cid, p| out.send(room, handle, false, cid, p));
            }
            Stage::Ending if since > END_MS => self.gone(i, w),
            _ => {}
        }
    }

    /// Looks for new devices, or for those paired.
    fn look(&mut self, now: u64) {
        let (classic, le) = self.does;
        if self.call.is_some() {
            return;
        }
        let searching = self.search_until > now;
        let missing = |b: &Bond| !self.links.iter().flatten().any(|l| l.id == b.id);
        let waited = |le: bool| self.bonds.iter().zip(&self.patience).position(|(b, p)| b.is_some_and(|b| b.addr.is_le() == le && missing(&b)) && !p.away && p.until <= now && (le || p.call));
        let to_call = waited(false).filter(|_| !searching);
        let scan = if !le {
            0
        } else if searching {
            2
        } else {
            (waited(true).is_some() && self.links.iter().any(|l| l.is_none())) as u8
        };
        if let Some(i) = to_call {
            self.patience[i].call = false;
            return self.dial_bond(i, None, false);
        }
        if scan != self.scan {
            if self.scan != 0 {
                self.command(hci::LE_SCAN_ENABLE, &[&[0, 0]]);
            }
            if scan != 0 {
                // For all, they are asked for the rest of what they say too:
                // half the time, so that links go on.
                self.command(hci::LE_SCAN_PARAMETERS, &[&[scan - 1, 0x60, 0, 0x30, 0, 0, 0]]);
                self.command(hci::LE_SCAN_ENABLE, &[&[1, scan - 1]]);
            }
            self.scan = scan;
        }
        if !classic || self.inquiry || self.naming {
            return;
        }
        // Between two inquiries, the names of those that did not say them.
        if let Some(s) = self.seen.iter_mut().flatten().find(|s| !s.told.addr.is_le() && !s.asked && s.told.name.as_str().is_empty()).filter(|_| searching) {
            s.asked = true;
            let addr = s.told.addr.bytes;
            self.naming = true;
            self.command(hci::REMOTE_NAME, &[&addr, &[1, 0, 0, 0]]);
        } else if searching {
            self.inquiry = true;
            // To all, for 5 s, any number of answers.
            self.command(hci::INQUIRY, &[&[0x33, 0x8B, 0x9E, 4, 0]]);
        }
    }

    // ---- What the user sees.

    pub fn view(&self) -> View {
        let mut devices = [None; DEVICES];
        let status = |id: u16, else_: Status| {
            if let Some(l) = self.links.iter().flatten().find(|l| l.id == id) {
                return match l.stage {
                    _ if l.pair => Status::Pairing,
                    Stage::Ready => Status::Connected,
                    Stage::Ending => else_,
                    _ => Status::Connecting,
                };
            }
            match self.call.filter(|c| c.id == id) {
                Some(c) if c.pair => Status::Pairing,
                Some(_) => Status::Connecting,
                None => else_,
            }
        };
        let bonds = self.bonds.iter().flatten().map(|b| {
            let percent = self.links.iter().flatten().find(|l| l.id == b.id && l.stage == Stage::Ready).and_then(|l| l.gatt.percent.or_else(|| l.audio.as_ref()?.headset.percent()));
            Device { id: b.id, name: self.shown(b.name, b.addr), class: b.class, status: status(b.id, Status::Paired), percent }
        });
        let seen = self.seen.iter().flatten().map(|s| Device {
            id: s.id,
            name: self.shown(s.told.name, s.told.addr),
            class: s.told.class.unwrap_or_default(),
            status: status(s.id, Status::Found),
            percent: None,
        });
        for (place, d) in devices.iter_mut().zip(bonds.chain(seen)) {
            *place = Some(d);
        }
        View {
            state: self.state,
            searching: self.search_until > self.now,
            devices,
            question: self.question.map(|q| (q.1, q.2)),
            note: self.note,
            plays: self.plays(),
        }
    }
}

#[cfg(test)]
mod tests;
