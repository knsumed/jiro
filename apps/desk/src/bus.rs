//! The message bus of one application (or of all the programs not kept
//! apart), and the desktop that answers on it: what `dbus-daemon`,
//! `xdg-desktop-portal` and a notification server do elsewhere. Only
//! programs that may do the same things are on it, so names are given to
//! whoever asks, and every signal goes to all who listen.
//!
//! The portal has files to choose, links and files to open, notifications,
//! the screen kept on, pictures of it, a trash, a secret for each
//! application, and the settings: dark, as arcane is.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::dbus::{self, Message, Val, CALL, ERROR, RETURN, SIGNAL};

mod notes;

const DBUS: &str = "org.freedesktop.DBus";
const NOTES: &str = "org.freedesktop.Notifications";
const SAVER: &str = "org.freedesktop.ScreenSaver";
/// The names of what answers here.
const OURS: [&str; 5] = [DBUS, PORTAL, DESK, NOTES, SAVER];
const PORTAL: &str = "org.freedesktop.portal.Desktop";
/// Who the portal is on the bus.
const DESK: &str = ":1.0";
const DESK_PATH: &str = "/org/freedesktop/portal/desktop";
const GUID: &str = "6a69726f6a69726f6a69726f6a69726f";
const ERR: &str = "org.freedesktop.DBus.Error.";
/// Bytes kept for a program that does not read them, before it is cut off.
const LATE: usize = 4 << 20;
/// Names one program may have, the longest one, and things it may ask of the user together.
const NAMES: usize = 32;
const NAME: usize = 255;
pub const ASKS: usize = 4;
/// Files one message may bring; what a chooser may be given to filter by,
/// and files to name at once.
const FILES: u32 = 16;
/// How long the rest of a message with files may take.
const STUCK_MS: u64 = 30_000;
const FILTERS: usize = 16;
const MANY: usize = 64;

/// What the bus does at once, without asking the user: jinxed's part (the
/// tests have their own).
pub trait Desk {
    /// Shows a notification (`jrt::sys::notify`).
    fn notify(&mut self, text: &str) -> Option<u32>;
    fn close_notification(&mut self, id: u32);
    /// Whether the screen is locked now.
    fn keep_screen(&mut self, on: bool) -> bool;
    /// The path of the first file connection `conn` sent that is not closed
    /// yet, and whether the application may change it.
    fn file(&mut self, conn: u32) -> Option<(String, bool)>;
    /// Writes all of `data` to it, and closes it.
    fn write_file(&mut self, conn: u32, data: &[u8]) -> bool;
    fn close_file(&mut self, conn: u32);
    fn trash(&mut self, path: &str) -> bool;
    /// The application's own: always the same bytes.
    fn secret(&mut self) -> Option<Vec<u8>>;
}

/// What the application asks of the user, with how to answer (`answer`).
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// A link to open.
    Link { back: Back, uri: String },
    /// A file to open in what opens it, or to be shown in its folder.
    File { back: Back, path: String, folder: bool },
    Choose { back: Back, what: Choice },
    /// A picture of the screen.
    Shot { back: Back },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub title: String,
    /// A new file's name; None: something that is there.
    pub save: Option<String>,
    /// A folder is wanted.
    pub folder: bool,
    /// Where to start.
    pub at: Option<String>,
    /// More than one may be chosen.
    pub several: bool,
    /// Names of kinds of files, and the patterns that fit them; the first
    /// is the one to start with.
    pub filters: Vec<(String, Vec<String>)>,
    /// A folder is wanted for these new files.
    pub files: Vec<String>,
}

/// How a request ends, as the portal says it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    Done = 0,
    /// The user did not want to.
    Refused = 1,
    Failed = 2,
}

/// Where an answer goes: the program, and the request it was given.
#[derive(Clone, Debug, PartialEq)]
pub struct Back {
    to: String,
    request: String,
}

struct Client {
    conn: u32,
    /// Its own name, `:1.N`.
    name: String,
    /// It said BEGIN: messages follow.
    open: bool,
    input: Vec<u8>,
    output: Vec<u8>,
    names: Vec<String>,
    /// It listens to signals.
    listens: bool,
    said_hello: bool,
    /// It listens to the screen being locked.
    hears_lock: bool,
    /// Bytes to come of a message too long to read.
    skip: usize,
    /// Files that came and that no message told of yet, and since when
    /// (`stuck`).
    came: u32,
    since: Option<u64>,
}

pub struct Bus {
    desk: Box<dyn Desk>,
    /// Which application it is; "" for the programs not kept apart.
    app: String,
    clients: Vec<Client>,
    made: u32,
    serial: u32,
    /// What it wants from the user: taken by who runs the bus.
    pub asks: Vec<Ask>,
    waiting: Vec<Back>,
    /// Files that came with the message being answered, not used yet.
    files: u32,
    /// Requests that end at once: after they are told of.
    ends: Vec<(Back, End, Vec<(&'static str, Val)>)>,
    notes: Vec<notes::Note>,
    keeps: Vec<notes::Keep>,
    /// Who hears when the screen locks, in which session, and whether it was
    /// told how it is.
    monitors: Vec<(String, String, bool)>,
    locked: bool,
    /// The accent colour of the desktop, 0xRRGGBB.
    pub accent: u32,
    /// It has the network: GLib then asks the portal how it is, and through
    /// what to go.
    pub net: bool,
}

type Answer = Result<Vec<Val>, (&'static str, String)>;

fn unknown(what: &str) -> Answer {
    Err(("UnknownMethod", format!("there is no {what} here")))
}

fn wrong() -> (&'static str, String) {
    ("InvalidArgs", "not what this method takes".into())
}

/// The endings of a kind of files, for those a desktop's programs ask for.
fn endings(mime: &str) -> &'static [&'static str] {
    match mime {
        "image/png" => &["*.png"],
        "image/jpeg" => &["*.jpg", "*.jpeg"],
        "image/gif" => &["*.gif"],
        "image/webp" => &["*.webp"],
        "image/bmp" => &["*.bmp"],
        "image/svg+xml" => &["*.svg"],
        "image/*" => &["*.png", "*.jpg", "*.jpeg", "*.gif", "*.webp", "*.bmp", "*.svg", "*.tif", "*.tiff", "*.ico", "*.avif"],
        "audio/*" => &["*.wav", "*.mp3", "*.ogg", "*.oga", "*.opus", "*.flac", "*.m4a", "*.aac"],
        "video/*" => &["*.mp4", "*.mkv", "*.webm", "*.avi", "*.mov", "*.ogv", "*.m4v"],
        "text/html" => &["*.html", "*.htm"],
        "application/pdf" => &["*.pdf"],
        "application/zip" => &["*.zip"],
        // shortcut: all files, until a type arcane does not know matters.
        _ => &["*"],
    }
}

/// A `(sa(us))` of the portal: a name, then patterns (0) and types (1).
fn filter(v: &Val) -> Option<(String, Vec<String>)> {
    let Val::Struct(f) = v else { return None };
    let [name, Val::A(_, all)] = &f[..] else { return None };
    let mut patterns = Vec::new();
    for p in all.iter().take(MANY) {
        let Val::Struct(p) = p else { return None };
        match &p[..] {
            [Val::I('u', 0), glob] => patterns.push(plain(glob.str()?)),
            [Val::I('u', 1), mime] => patterns.extend(endings(mime.str()?).iter().map(|e| String::from(*e))),
            _ => return None,
        }
    }
    Some((name.str()?.into(), patterns))
}

/// `*.[pP][nN][gG]`, how GTK writes any case, is `*.png`: case does not
/// count here.
fn plain(glob: &str) -> String {
    let mut out = String::new();
    let mut rest = glob;
    while let Some((before, after)) = rest.split_once('[') {
        let Some((of, after)) = after.split_once(']') else { break };
        out += before;
        out.extend(of.chars().next());
        rest = after;
    }
    out + rest
}

impl Bus {
    pub fn new(desk: Box<dyn Desk>, app: &str) -> Bus {
        Bus {
            desk,
            app: app.into(),
            clients: vec![],
            made: 0,
            serial: 0,
            asks: vec![],
            waiting: vec![],
            files: 0,
            ends: vec![],
            notes: vec![],
            keeps: vec![],
            monitors: vec![],
            locked: false,
            accent: 0,
            net: false,
        }
    }

    /// `files` files and bytes from connection `conn`, a new one or not.
    /// False: it must end.
    pub fn receive(&mut self, conn: u32, files: u32, bytes: &[u8]) -> bool {
        let i = self.clients.iter().position(|c| c.conn == conn).unwrap_or_else(|| {
            self.made += 1;
            self.clients.push(Client {
                conn,
                name: format!(":1.{}", self.made),
                open: false,
                input: vec![],
                output: vec![],
                names: vec![],
                listens: false,
                said_hello: false,
                hears_lock: false,
                skip: 0,
                came: 0,
                since: None,
            });
            self.clients.len() - 1
        });
        let c = &mut self.clients[i];
        c.came += files;
        let bytes = skipped(&mut c.skip, bytes);
        c.input.extend_from_slice(bytes);
        while !self.clients[i].open {
            // The conversation before messages is lines of text.
            let c = &mut self.clients[i];
            let Some(end) = c.input.windows(2).position(|w| w == b"\r\n") else { return c.input.len() < 4096 && c.came == 0 };
            let line: Vec<u8> = c.input.drain(..end + 2).collect();
            let line = String::from_utf8_lossy(&line[..end]).to_string();
            let answer = match line.trim_start_matches('\0').split(' ').next().unwrap_or("") {
                // Only the application's own programs get here.
                // Without saying who it is yet: it is asked.
                "AUTH" if line.trim_end().ends_with(" EXTERNAL") => "DATA\r\n".into(),
                "AUTH" if line.contains(" EXTERNAL") => format!("OK {GUID}\r\n"),
                "AUTH" | "CANCEL" | "ERROR" => "REJECTED EXTERNAL\r\n".into(),
                "DATA" => format!("OK {GUID}\r\n"),
                "NEGOTIATE_UNIX_FD" => "AGREE_UNIX_FD\r\n".into(),
                "BEGIN" => {
                    c.open = true;
                    continue;
                }
                _ => "ERROR\r\n".into(),
            };
            if c.output.len() >= LATE {
                return false;
            }
            c.output.extend(answer.bytes());
        }
        loop {
            let c = &mut self.clients[i];
            let read = match dbus::size(&c.input) {
                Ok(Some(n)) if n > dbus::MAX => {
                    // A picture in a notification, most of the time: the
                    // program is told, and the rest does not count.
                    let head = Message::start(&c.input);
                    if head.is_none() && c.input.len() <= dbus::MAX {
                        return true;
                    }
                    head.map(|(m, _)| {
                        c.skip = n;
                        let left = skipped(&mut c.skip, &c.input).to_vec();
                        c.input = left;
                        (m, true)
                    })
                }
                Ok(Some(n)) if n <= c.input.len() => {
                    let b: Vec<u8> = c.input.drain(..n).collect();
                    Message::read(&b).map(|m| (m, false))
                }
                // Files come with the first byte of their message.
                Ok(_) => return c.came == 0 || !c.input.is_empty(),
                Err(()) => return false,
            };
            let Some((mut m, long)) = read.filter(|(m, _)| m.files <= FILES && m.files <= c.came) else { return false };
            c.came -= m.files;
            self.files = m.files;
            if long {
                m.from = self.clients[i].name.clone();
                self.reply(i, &m, Err(("LimitsExceeded", "a message this long is not read".into())));
            } else {
                self.message(i, m);
            }
            while self.files > 0 {
                self.close_file(i);
            }
        }
    }

    /// A connection whose files wait for the rest of their message for too
    /// long at `now` (in ms): it must end. Its own other end may be among
    /// them, and then it never would.
    pub fn stuck(&mut self, now: u64) -> Option<u32> {
        for c in &mut self.clients {
            c.since = if c.came == 0 { None } else { c.since.or(Some(now)) };
        }
        self.clients.iter().find(|c| c.since.is_some_and(|t| now.saturating_sub(t) >= STUCK_MS)).map(|c| c.conn)
    }

    /// The connection of the program `back` goes to.
    pub fn conn(&self, back: &Back) -> Option<u32> {
        self.clients.iter().find(|c| c.name == back.to).map(|c| c.conn)
    }

    /// Connection `conn` is over.
    pub fn closed(&mut self, conn: u32) {
        let Some(i) = self.clients.iter().position(|c| c.conn == conn) else { return };
        let c = self.clients.remove(i);
        self.waiting.retain(|b| b.to != c.name);
        self.forget(&c.name);
        for name in c.names.iter().chain([&c.name]) {
            self.owner_changed(name, &c.name, "");
        }
    }

    /// Sends what waits, with `send` (how many bytes it took; None: the
    /// connection is over). True if some is left.
    pub fn flush(&mut self, mut send: impl FnMut(u32, &[u8]) -> Option<usize>) -> bool {
        for c in self.clients.iter_mut() {
            while !c.output.is_empty() {
                let piece = &c.output[..c.output.len().min(16 << 10)];
                match send(c.conn, piece) {
                    Some(0) => break,
                    Some(n) => drop(c.output.drain(..n)),
                    None => c.output.clear(),
                }
            }
        }
        self.clients.iter().any(|c| !c.output.is_empty())
    }

    fn post(&mut self, i: usize, m: &Message) {
        let c = &mut self.clients[i];
        if c.output.len() < LATE {
            c.output.extend(m.write());
        }
    }

    fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1).max(1);
        self.serial
    }

    /// Who has `name`.
    fn owner(&self, name: &str) -> Option<usize> {
        self.clients.iter().position(|c| c.name == name || c.names.iter().any(|n| n == name))
    }

    fn message(&mut self, i: usize, mut m: Message) {
        m.from = self.clients[i].name.clone();
        let mine = OURS.contains(&&*m.to);
        if m.kind == SIGNAL {
            self.tell(&m);
        } else if mine || (m.to.is_empty() && m.kind == CALL) {
            if m.kind == CALL {
                self.call(i, &m);
            }
        } else if m.files > 0 {
            // shortcut: they stop here, until two programs on one bus need
            // to give each other files (jinxed would have to send them on).
            self.reply(i, &m, Err(("NotSupported", "files go to the desktop only".into())));
        } else if let Some(to) = self.owner(&m.to) {
            self.post(to, &m);
        } else {
            self.reply(i, &m, Err(("ServiceUnknown", format!("nobody is called {}", m.to))));
        }
    }

    /// A signal: to one, or to all who listen.
    fn tell(&mut self, m: &Message) {
        for i in 0..self.clients.len() {
            let c = &self.clients[i];
            let its = if m.to.is_empty() { c.listens } else { c.name == m.to || c.names.contains(&m.to) };
            if its {
                self.post(i, m);
            }
        }
    }

    fn signal(&mut self, from: &str, path: &str, interface: &str, member: &str, to: &str, body: Vec<Val>) {
        let serial = self.next_serial();
        let (path, interface, member) = (path.into(), interface.into(), member.into());
        self.tell(&Message { kind: SIGNAL, flags: 1, serial, path, interface, member, to: to.into(), from: from.into(), body, ..Message::default() });
    }

    fn owner_changed(&mut self, name: &str, old: &str, new: &str) {
        self.signal(DBUS, "/org/freedesktop/DBus", DBUS, "NameOwnerChanged", "", vec![Val::s(name), Val::s(old), Val::s(new)]);
    }

    fn reply(&mut self, i: usize, m: &Message, answer: Answer) {
        if !m.wants_answer() {
            return;
        }
        let serial = self.next_serial();
        let to = self.clients[i].name.clone();
        let from = if m.to == DBUS || m.to.is_empty() { DBUS } else { DESK }.into();
        let mut a = Message { kind: RETURN, flags: 1, serial, answers: m.serial, to, from, ..Message::default() };
        match answer {
            Ok(body) => a.body = body,
            Err((name, why)) => (a.kind, a.error, a.body) = (ERROR, format!("{ERR}{name}"), vec![Val::s(&why)]),
        }
        self.post(i, &a);
    }

    fn call(&mut self, i: usize, m: &Message) {
        let bus = m.to == DBUS || m.to.is_empty();
        if bus && m.member == "Hello" && !self.clients[i].said_hello {
            self.clients[i].said_hello = true;
            let name = self.clients[i].name.clone();
            self.reply(i, m, Ok(vec![Val::s(&name)]));
            self.signal(DBUS, "/org/freedesktop/DBus", DBUS, "NameAcquired", &name, vec![Val::s(&name)]);
            self.owner_changed(&name, "", &name);
            return;
        }
        let answer = match &*m.interface {
            "org.freedesktop.DBus.Peer" => match &*m.member {
                "Ping" => Ok(vec![]),
                "GetMachineId" => Ok(vec![Val::s(GUID)]),
                what => unknown(what),
            },
            "org.freedesktop.DBus.Introspectable" => Ok(vec![Val::s("<node/>")]),
            "org.freedesktop.DBus.Properties" => self.properties(m, bus),
            _ if bus => {
                if self.names(i, m) {
                    return;
                }
                self.bus_call(m)
            }
            "org.freedesktop.portal.Request" | "org.freedesktop.portal.Session" if m.member == "Close" => {
                let name = self.clients[i].name.clone();
                self.waiting.retain(|b| b.to != name || b.request != m.path);
                self.monitors.retain(|(to, session, _)| *to != name || *session != m.path);
                self.let_go(i, &Val::S('o', m.path.clone()));
                Ok(vec![])
            }
            NOTES => self.notifications(i, m),
            SAVER => self.screen_saver(i, m),
            _ if m.path != DESK_PATH => unknown(&m.path),
            _ => {
                let before = self.asks.len();
                let answer = self.portal(i, m);
                self.reply(i, m, answer);
                // The request is told to the application first.
                debug_assert!(self.asks.len() <= before + 1);
                for (back, end, results) in core::mem::take(&mut self.ends) {
                    self.answer(&back, end, results);
                }
                return;
            }
        };
        self.reply(i, m, answer);
    }

    fn properties(&mut self, m: &Message, bus: bool) -> Answer {
        let version = |i: &str| match i.strip_prefix("org.freedesktop.portal.")? {
            "FileChooser" => Some(3),
            "OpenURI" => Some(3),
            "Settings" => Some(2),
            "Notification" | "Trash" | "Account" | "Email" => Some(1),
            "Inhibit" => Some(3),
            "Screenshot" => Some(2),
            "Secret" if !self.app.is_empty() => Some(1),
            "NetworkMonitor" if self.net => Some(3),
            "ProxyResolver" if self.net => Some(1),
            _ => None,
        };
        let v = m.text(0).filter(|_| !bus).and_then(version);
        match (&*m.member, v) {
            ("Get", Some(v)) if m.text(1) == Some("version") => Ok(vec![Val::u(v).v()]),
            ("GetAll", Some(v)) => Ok(vec![Val::dict(vec![("version", Val::u(v))])]),
            ("GetAll", None) if bus => Ok(vec![Val::dict(vec![])]),
            _ => Err(("UnknownProperty", "there is no such property here".into())),
        }
    }

    /// RequestName, ReleaseName, AddMatch and RemoveMatch, which change
    /// client `i`. True if `m` was one.
    fn names(&mut self, i: usize, m: &Message) -> bool {
        let me = self.clients[i].name.clone();
        let answer = match (&*m.member, m.text(0)) {
            ("AddMatch", Some(what)) => {
                self.clients[i].listens = true;
                self.clients[i].hears_lock |= what.contains("ScreenSaver");
                Ok(vec![])
            }
            ("RemoveMatch", Some(_)) => Ok(vec![]),
            ("RequestName", Some(name)) => {
                let owner = self.owner(name);
                if name.starts_with(':') || name.len() > NAME || OURS.contains(&name) || self.clients[i].names.len() == NAMES {
                    Err(("AccessDenied", "that name cannot be had".into()))
                } else if let Some(o) = owner {
                    // Already the owner, or it exists.
                    Ok(vec![Val::u(if o == i { 4 } else { 3 })])
                } else {
                    let name = String::from(name);
                    self.clients[i].names.push(name.clone());
                    self.reply(i, m, Ok(vec![Val::u(1)]));
                    self.signal(DBUS, "/org/freedesktop/DBus", DBUS, "NameAcquired", &me, vec![Val::s(&name)]);
                    self.owner_changed(&name, "", &me);
                    return true;
                }
            }
            ("ReleaseName", Some(name)) => {
                let had = self.clients[i].names.iter().position(|n| n == name);
                if let Some(at) = had {
                    let name = self.clients[i].names.remove(at);
                    self.reply(i, m, Ok(vec![Val::u(1)]));
                    self.owner_changed(&name, &me, "");
                    return true;
                }
                // Another's, or nobody's.
                Ok(vec![Val::u(if self.owner(name).is_some() { 3 } else { 2 })])
            }
            _ => return false,
        };
        self.reply(i, m, answer);
        true
    }

    fn bus_call(&mut self, m: &Message) -> Answer {
        let of = |name: &str| match name {
            DBUS => Some(DBUS.into()),
            _ if OURS.contains(&name) => Some(String::from(DESK)),
            _ => self.owner(name).map(|i| self.clients[i].name.clone()),
        };
        let nobody = |name: &str| Err(("NameHasNoOwner", format!("nobody is called {name}")));
        match (&*m.member, m.text(0)) {
            ("GetNameOwner", Some(name)) => of(name).map_or_else(|| nobody(name), |o| Ok(vec![Val::s(&o)])),
            ("NameHasOwner", Some(name)) => Ok(vec![Val::B(of(name).is_some())]),
            ("ListQueuedOwners", Some(name)) => of(name).map_or_else(|| nobody(name), |o| Ok(vec![Val::A("s".into(), vec![Val::s(&o)])])),
            ("StartServiceByName", Some(name)) => match of(name) {
                Some(_) => Ok(vec![Val::u(2)]),
                None => Err(("ServiceUnknown", format!("nobody is called {name}"))),
            },
            ("ListNames", _) => {
                let mut all = Vec::from(OURS.map(Val::s));
                all.extend(self.clients.iter().flat_map(|c| c.names.iter().chain([&c.name])).map(|n| Val::s(n)));
                Ok(vec![Val::A("s".into(), all)])
            }
            ("ListActivatableNames", _) => Ok(vec![Val::A("s".into(), vec![Val::s(PORTAL)])]),
            ("GetId", _) => Ok(vec![Val::s(GUID)]),
            ("GetConnectionUnixUser", Some(name)) if of(name).is_some() => Ok(vec![Val::u(1000)]),
            ("GetConnectionCredentials", Some(name)) if of(name).is_some() => Ok(vec![Val::dict(vec![("UnixUserID", Val::u(1000))])]),
            (what, _) => unknown(what),
        }
    }

    fn settings(&self) -> Vec<(&'static str, Vec<(&'static str, Val)>)> {
        let part = |shift: u32| Val::X('d', (f64::from((self.accent >> shift) as u8) / 255.0).to_bits());
        vec![
            ("org.freedesktop.appearance", vec![
                ("color-scheme", Val::u(1)),
                ("accent-color", Val::Struct(vec![part(16), part(8), part(0)])),
                ("contrast", Val::u(0)),
            ]),
            ("org.gnome.desktop.interface", vec![("color-scheme", Val::s("prefer-dark")), ("gtk-theme", Val::s("Adwaita"))]),
        ]
    }

    fn portal(&mut self, i: usize, m: &Message) -> Answer {
        let interface = m.interface.strip_prefix("org.freedesktop.portal.").unwrap_or("");
        match (interface, &*m.member) {
            ("Settings", "Read" | "ReadOne") => {
                let (Some(space), Some(key)) = (m.text(0), m.text(1)) else { return Err(wrong()) };
                let all = self.settings();
                let v = all.iter().filter(|(s, _)| *s == space).flat_map(|(_, keys)| keys).find(|(k, _)| *k == key);
                let Some((_, v)) = v else { return Err(("Failed", "there is no such setting".into())) };
                // `Read` wraps it twice (an old mistake everyone expects).
                let v = v.clone().v();
                Ok(vec![if m.member == "Read" { v.v() } else { v }])
            }
            ("Settings", "ReadAll") => {
                let Some(Val::A(_, wanted)) = m.body.first() else { return Err(wrong()) };
                let its = |space: &str| {
                    wanted.is_empty() || wanted.iter().filter_map(Val::str).any(|w| w.is_empty() || w == space || w.strip_suffix('*').is_some_and(|w| space.starts_with(w)))
                };
                let all = self.settings().into_iter().filter(|(s, _)| its(s));
                let all = all.map(|(s, keys)| Val::Entry((Val::s(s), Val::dict(keys)).into())).collect();
                Ok(vec![Val::A("{sa{sv}}".into(), all)])
            }
            ("OpenURI", "OpenURI") => {
                let uri = String::from(m.text(1).ok_or_else(wrong)?);
                self.ask(i, m, |back| Ask::Link { back, uri })
            }
            ("OpenURI", "OpenFile" | "OpenDirectory") => {
                let folder = m.member == "OpenDirectory";
                let (path, may) = self.file(i, m.body.get(1)).ok_or_else(wrong)?;
                // What opens it could change it.
                if !may && m.body.get(2).and_then(|o| o.get("writable")) == Some(&Val::B(true)) {
                    return Err(("AccessDenied", "the application cannot change it either".into()));
                }
                self.ask(i, m, |back| Ask::File { back, path, folder })
            }
            ("Screenshot", "Screenshot") => self.ask(i, m, |back| Ask::Shot { back }),
            ("Notification", _) => self.portal_notification(i, m),
            ("Inhibit", "Inhibit") => {
                let flags = m.body.get(1).ok_or_else(wrong)?;
                let back = self.request(i, m);
                // 8: idle. arcane does not end a session, or sleep, by itself.
                if matches!(flags, Val::I('u', f) if f & 8 != 0) {
                    self.keep(i, Val::S('o', back.request.clone()))?;
                }
                self.at_once(back, End::Done, vec![])
            }
            ("Inhibit", "CreateMonitor") => {
                let back = self.request(i, m);
                let token = m.body.get(1).and_then(|o| o.get("session_handle_token")).and_then(Val::str).filter(|t| is_token(t)).ok_or_else(wrong)?;
                let session = format!("{DESK_PATH}/session/{}/{token}", back.to[1..].replace('.', "_"));
                if self.monitors.len() == MANY {
                    return Err(("LimitsExceeded", "too many listen".into()));
                }
                self.monitors.push((back.to.clone(), session.clone(), false));
                self.at_once(back, End::Done, vec![("session_handle", Val::s(&session))])
            }
            ("Inhibit", "QueryEndResponse") => Ok(vec![]),
            ("Trash", "TrashFile") => {
                let its = self.file(i, m.body.first()).filter(|f| f.1);
                Ok(vec![Val::u(its.is_some_and(|(path, _)| self.desk.trash(&path)) as u32)])
            }
            // Nobody else has it: the programs not kept apart have a
            // folder for theirs.
            ("Secret", "RetrieveSecret") if !self.app.is_empty() => {
                if !self.has_file(i, m.body.first()) {
                    return Err(wrong());
                }
                let secret = self.desk.secret();
                self.files -= 1;
                let conn = self.clients[i].conn;
                let given = match &secret {
                    Some(s) => self.desk.write_file(conn, s),
                    None => {
                        self.desk.close_file(conn);
                        false
                    }
                };
                let back = self.request(i, m);
                self.at_once(back, if given { End::Done } else { End::Failed }, vec![])
            }
            // Who the user is stays theirs; and arcane has no mail program.
            ("Account", "GetUserInformation") => {
                let back = self.request(i, m);
                self.at_once(back, End::Refused, vec![])
            }
            ("Email", "ComposeEmail") => {
                let back = self.request(i, m);
                self.at_once(back, End::Failed, vec![])
            }
            ("FileChooser", "SaveFiles") => {
                let title = String::from(m.text(1).ok_or_else(wrong)?);
                let options = m.body.get(2).ok_or_else(wrong)?;
                let Some(Val::A(_, files)) = options.get("files") else { return Err(wrong()) };
                let files: Option<Vec<String>> = files.iter().map(|f| f.path().filter(|n| !n.is_empty() && !n.starts_with('.') && !n.contains(['/', '\n']))).collect();
                let files = files.filter(|f| !f.is_empty() && f.len() <= MANY).ok_or_else(wrong)?;
                let what = Choice { title, folder: true, at: options.get("current_folder").and_then(Val::path), files, ..Choice::default() };
                self.ask(i, m, |back| Ask::Choose { back, what })
            }
            ("FileChooser", "OpenFile" | "SaveFile") => {
                let title = String::from(m.text(1).ok_or_else(wrong)?);
                let options = m.body.get(2).ok_or_else(wrong)?;
                let file = options.get("current_file").and_then(Val::path);
                let name = options.get("current_name").and_then(Val::str).map(String::from);
                let name = name.or_else(|| Some(file.as_ref()?.rsplit('/').next()?.into())).unwrap_or_default();
                let mut filters: Vec<_> = match options.get("filters") {
                    Some(Val::A(_, all)) => all.iter().take(FILTERS).filter_map(filter).collect(),
                    _ => vec![],
                };
                if let Some(first) = options.get("current_filter").and_then(filter) {
                    filters.retain(|f| *f != first);
                    filters.insert(0, first);
                }
                let what = Choice {
                    title,
                    several: options.get("multiple") == Some(&Val::B(true)),
                    filters,
                    files: vec![],
                    save: (m.member == "SaveFile").then_some(name),
                    folder: options.get("directory") == Some(&Val::B(true)),
                    at: options.get("current_folder").and_then(Val::path).or_else(|| Some(file.as_ref()?.rsplit_once('/')?.0.into())),
                };
                self.ask(i, m, |back| Ask::Choose { back, what })
            }
            // shortcut: always said to be there, until jinxed tells flat when a
            // cable is pulled; what the application tries then fails.
            ("NetworkMonitor", "GetAvailable" | "CanReach") if self.net => Ok(vec![Val::B(true)]),
            ("NetworkMonitor", "GetMetered") if self.net => Ok(vec![Val::B(false)]),
            ("NetworkMonitor", "GetConnectivity") if self.net => Ok(vec![Val::u(4)]),
            ("NetworkMonitor", "GetStatus") if self.net => Ok(vec![Val::dict(vec![("available", Val::B(true)), ("metered", Val::B(false)), ("connectivity", Val::u(4))])]),
            ("ProxyResolver", "Lookup") if self.net => Ok(vec![Val::A("s".into(), vec![Val::s("direct://")])]),
            (_, what) => unknown(what),
        }
    }

    /// Something for the user: the answer is a request, the outcome a
    /// signal of it, later.
    fn ask(&mut self, i: usize, m: &Message, make: impl FnOnce(Back) -> Ask) -> Answer {
        if self.waiting.len() >= ASKS {
            return Err(("LimitsExceeded", "answer the others first".into()));
        }
        let back = self.request(i, m);
        let request = back.request.clone();
        self.waiting.push(back.clone());
        self.asks.push(make(back));
        Ok(vec![Val::S('o', request)])
    }

    /// A request that is over as soon as it is told of.
    fn at_once(&mut self, back: Back, end: End, results: Vec<(&'static str, Val)>) -> Answer {
        let request = back.request.clone();
        self.waiting.push(back.clone());
        self.ends.push((back, end, results));
        Ok(vec![Val::S('o', request)])
    }

    /// Is file number `at` of the message there? Those before it are closed.
    fn has_file(&mut self, i: usize, at: Option<&Val>) -> bool {
        let Some(&Val::I('h', n)) = at else { return false };
        for _ in 0..n.min(self.files) {
            self.close_file(i);
        }
        self.files > 0
    }

    fn file(&mut self, i: usize, at: Option<&Val>) -> Option<(String, bool)> {
        self.has_file(i, at).then(|| self.desk.file(self.clients[i].conn)).flatten()
    }

    fn close_file(&mut self, i: usize) {
        self.files -= 1;
        self.desk.close_file(self.clients[i].conn);
    }

    /// The name of the request `m` makes.
    fn request(&mut self, i: usize, m: &Message) -> Back {
        let to = self.clients[i].name.clone();
        let token = m.body.iter().find_map(|v| v.get("handle_token")).and_then(Val::str).map(String::from);
        let token = token.filter(|t| is_token(t));
        let token = token.unwrap_or_else(|| format!("arcane{}", self.next_serial()));
        let request = format!("{DESK_PATH}/request/{}/{token}", to[1..].replace('.', "_"));
        Back { to, request }
    }

    /// Does the application still want this answer?
    pub fn waits(&self, back: &Back) -> bool {
        self.waiting.contains(back)
    }

    /// What the user did, and what comes of it.
    pub fn answer(&mut self, back: &Back, end: End, results: Vec<(&str, Val)>) {
        let Some(at) = self.waiting.iter().position(|b| b == back) else { return };
        self.waiting.remove(at);
        let body = vec![Val::u(end as u32), Val::dict(results)];
        self.signal(DESK, &back.request, "org.freedesktop.portal.Request", "Response", &back.to, body);
    }
}

/// What is left of `bytes` after the first `skip`, which counts down.
fn skipped<'a>(skip: &mut usize, bytes: &'a [u8]) -> &'a [u8] {
    let n = bytes.len().min(*skip);
    *skip -= n;
    &bytes[n..]
}

fn is_token(t: &str) -> bool {
    !t.is_empty() && t.len() <= NAME && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `file://` and the path, what is not plain as `%XX`.
pub fn uri(path: &str) -> String {
    let mut s = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            s.push(b as char);
        } else {
            s += &format!("%{b:02X}");
        }
    }
    s
}

#[cfg(test)]
mod tests;
