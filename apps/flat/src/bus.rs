//! The message bus of one application, and the desktop that answers on it:
//! what `dbus-daemon` and `xdg-desktop-portal` do elsewhere. Only the
//! application's own programs are on it, so names are given to whoever
//! asks, and every signal goes to all who listen.
//!
//! The portal has files to choose, links to open and the settings: dark, as
//! arcane is.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::dbus::{self, Message, Val, CALL, ERROR, RETURN, SIGNAL};

const DBUS: &str = "org.freedesktop.DBus";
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

/// What the application asks of the user, with how to answer (`answer`).
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// A link to open.
    Link { back: Back, uri: String },
    Choose { back: Back, what: Choice },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub title: String,
    /// A new file's name; None: something that is there.
    pub save: Option<String>,
    /// A folder is wanted.
    pub folder: bool,
    /// Where to start.
    pub at: Option<String>,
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
}

#[derive(Default)]
pub struct Bus {
    clients: Vec<Client>,
    made: u32,
    serial: u32,
    /// What it wants from the user: taken by who runs the bus.
    pub asks: Vec<Ask>,
    waiting: Vec<Back>,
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

impl Bus {
    /// Bytes from connection `conn`, a new one or not. False: it must end.
    pub fn receive(&mut self, conn: u32, bytes: &[u8]) -> bool {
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
            });
            self.clients.len() - 1
        });
        self.clients[i].input.extend_from_slice(bytes);
        while !self.clients[i].open {
            // The conversation before messages is lines of text.
            let c = &mut self.clients[i];
            let Some(end) = c.input.windows(2).position(|w| w == b"\r\n") else { return c.input.len() < 4096 };
            let line: Vec<u8> = c.input.drain(..end + 2).collect();
            let line = String::from_utf8_lossy(&line[..end]).to_string();
            let answer = match line.trim_start_matches('\0').split(' ').next().unwrap_or("") {
                // Only the application's own programs get here.
                // Without saying who it is yet: it is asked.
                "AUTH" if line.trim_end().ends_with(" EXTERNAL") => "DATA\r\n".into(),
                "AUTH" if line.contains(" EXTERNAL") => format!("OK {GUID}\r\n"),
                "AUTH" | "CANCEL" | "ERROR" => "REJECTED EXTERNAL\r\n".into(),
                "DATA" => format!("OK {GUID}\r\n"),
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
            let n = match dbus::size(&c.input) {
                Ok(Some(n)) if n <= c.input.len() => n,
                Ok(_) => return true,
                Err(()) => return false,
            };
            let b: Vec<u8> = c.input.drain(..n).collect();
            let Some(m) = Message::read(&b) else { return false };
            self.message(i, m);
        }
    }

    /// Connection `conn` is over.
    pub fn closed(&mut self, conn: u32) {
        let Some(i) = self.clients.iter().position(|c| c.conn == conn) else { return };
        let c = self.clients.remove(i);
        self.waiting.retain(|b| b.to != c.name);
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
        let mine = matches!(&*m.to, DBUS | PORTAL | DESK);
        if m.kind == SIGNAL {
            self.tell(&m);
        } else if mine || (m.to.is_empty() && m.kind == CALL) {
            if m.kind == CALL {
                self.call(i, &m);
            }
        } else if let Some(to) = self.owner(&m.to) {
            // Files cannot be passed on: their numbers would name nothing.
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
            "org.freedesktop.portal.Request" if m.member == "Close" => {
                let name = self.clients[i].name.clone();
                self.waiting.retain(|b| b.to != name || b.request != m.path);
                Ok(vec![])
            }
            _ if m.path != DESK_PATH => unknown(&m.path),
            _ => {
                let before = self.asks.len();
                let answer = self.portal(i, m);
                self.reply(i, m, answer);
                // The request is told to the application first.
                debug_assert!(self.asks.len() <= before + 1);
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
            ("AddMatch", Some(_)) => {
                self.clients[i].listens = true;
                Ok(vec![])
            }
            ("RemoveMatch", Some(_)) => Ok(vec![]),
            ("RequestName", Some(name)) => {
                let owner = self.owner(name);
                if name.starts_with(':') || name.len() > NAME || matches!(name, DBUS | PORTAL) || self.clients[i].names.len() == NAMES {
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
            PORTAL | DESK => Some(String::from(DESK)),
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
                let mut all = vec![Val::s(DBUS), Val::s(PORTAL), Val::s(DESK)];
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
            ("FileChooser", "OpenFile" | "SaveFile") => {
                let title = String::from(m.text(1).ok_or_else(wrong)?);
                let options = m.body.get(2).ok_or_else(wrong)?;
                let file = options.get("current_file").and_then(Val::path);
                let name = options.get("current_name").and_then(Val::str).map(String::from);
                let name = name.or_else(|| Some(file.as_ref()?.rsplit('/').next()?.into())).unwrap_or_default();
                let what = Choice {
                    title,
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
        let to = self.clients[i].name.clone();
        let token = m.body.iter().find_map(|v| v.get("handle_token")).and_then(Val::str).map(String::from);
        let token = token.filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
        let token = token.unwrap_or_else(|| format!("arcane{}", self.next_serial()));
        let request = format!("{DESK_PATH}/request/{}/{token}", to[1..].replace('.', "_"));
        let back = Back { to, request: request.clone() };
        self.waiting.push(back.clone());
        self.asks.push(make(back));
        Ok(vec![Val::S('o', request)])
    }

    /// Does the application still want this answer?
    pub fn waits(&self, back: &Back) -> bool {
        self.waiting.contains(back)
    }

    /// What the user did: `file` chosen, or done with nothing to give.
    pub fn answer(&mut self, back: &Back, end: End, file: Option<&str>) {
        let Some(at) = self.waiting.iter().position(|b| b == back) else { return };
        self.waiting.remove(at);
        let results = file.map(|f| ("uris", Val::A("s".into(), vec![Val::s(&uri(f))])));
        let body = vec![Val::u(end as u32), Val::dict(results.into_iter().collect())];
        self.signal(DESK, &back.request, "org.freedesktop.portal.Request", "Response", &back.to, body);
    }
}

/// `file://` and the path, what is not plain as `%XX`.
fn uri(path: &str) -> String {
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
mod tests {
    use super::*;

    fn call(to: &str, path: &str, name: &str, body: Vec<Val>) -> Message {
        let (interface, member) = name.rsplit_once('.').unwrap();
        Message { kind: CALL, serial: 7, path: path.into(), interface: interface.into(), member: member.into(), to: to.into(), body, ..Message::default() }
    }

    /// What connection `conn` gets.
    fn heard(b: &mut Bus, conn: u32) -> Vec<Message> {
        let mut bytes = vec![];
        b.flush(|c, d| {
            if c == conn {
                bytes.extend_from_slice(d);
            }
            Some(d.len())
        });
        let mut all = vec![];
        while let Ok(Some(n)) = dbus::size(&bytes) {
            all.push(Message::read(&bytes[..n]).unwrap());
            bytes.drain(..n);
        }
        assert!(bytes.is_empty());
        all
    }

    fn joined(b: &mut Bus, conn: u32) -> String {
        assert!(b.receive(conn, b"\0AUTH EXT") && b.receive(conn, b"ERNAL 31303030\r\nNEGOTIATE_UNIX_FD\r\n"));
        let mut said = vec![];
        b.flush(|_, d| {
            said.extend_from_slice(d);
            Some(d.len())
        });
        assert_eq!(said, format!("OK {GUID}\r\nERROR\r\n").as_bytes());
        // The first message may come with the end of the conversation, cut.
        let hello = call(DBUS, "/org/freedesktop/DBus", "org.freedesktop.DBus.Hello", vec![]).write();
        assert!(b.receive(conn, &[b"BEGIN\r\n", &hello[..20]].concat()) && b.receive(conn, &hello[20..]));
        let got = heard(b, conn);
        assert_eq!((got[0].kind, got[0].answers), (RETURN, 7));
        got[0].text(0).unwrap().into()
    }

    fn ask(b: &mut Bus, conn: u32, m: Message) -> Vec<Message> {
        assert!(b.receive(conn, &m.write()));
        heard(b, conn)
    }

    #[test]
    fn programs_find_one_another() {
        let mut b = Bus::default();
        let (one, two) = (joined(&mut b, 3), joined(&mut b, 5));
        assert_ne!(one, two);
        let bus = |name: &str, body| call(DBUS, "/org/freedesktop/DBus", &format!("{DBUS}.{name}"), body);
        ask(&mut b, 5, bus("AddMatch", vec![Val::s("type='signal'")]));
        assert_eq!(ask(&mut b, 3, bus("RequestName", vec![Val::s("org.x.App"), Val::u(4)]))[0].body, [Val::u(1)]);
        assert_eq!(ask(&mut b, 5, bus("RequestName", vec![Val::s("org.x.App"), Val::u(4)])).last().unwrap().body, [Val::u(3)]);
        assert_eq!(ask(&mut b, 5, bus("GetNameOwner", vec![Val::s("org.x.App")]))[0].text(0), Some(&*one));
        assert_eq!(ask(&mut b, 5, bus("RequestName", vec![Val::s(PORTAL)]))[0].kind, ERROR);
        // A call goes to the owner, who sees who called; so does its answer.
        assert!(b.receive(5, &call("org.x.App", "/a", "a.b.C", vec![Val::u(2)]).write()));
        let got = heard(&mut b, 3);
        assert_eq!((&*got[0].from, &*got[0].member, &got[0].body[..]), (&*two, "C", &[Val::u(2)][..]));
        let back = Message { kind: RETURN, serial: 1, answers: 7, to: two.clone(), ..Message::default() };
        assert!(b.receive(3, &back.write()));
        assert_eq!(heard(&mut b, 5)[0].from, one);
        assert_eq!(ask(&mut b, 3, call("org.y", "/a", "a.b.C", vec![]))[0].error, format!("{ERR}ServiceUnknown"));
        // It leaves: the one who listens hears it.
        b.closed(3);
        let got = heard(&mut b, 5);
        assert_eq!(got[0].body, [Val::s("org.x.App"), Val::s(&one), Val::s("")]);
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn a_file_is_chosen() {
        let mut b = Bus::default();
        let me = joined(&mut b, 0);
        let options = Val::dict(vec![("handle_token", Val::s("t1")), ("current_name", Val::s("a.txt"))]);
        let m = call(PORTAL, DESK_PATH, "org.freedesktop.portal.FileChooser.SaveFile", vec![Val::s(""), Val::s("Save"), options]);
        let request = format!("{DESK_PATH}/request/1_1/t1");
        assert_eq!(ask(&mut b, 0, m)[0].body, [Val::S('o', request.clone())]);
        let Some(Ask::Choose { back, what }) = b.asks.pop() else { panic!() };
        assert_eq!(what, Choice { title: "Save".into(), save: Some("a.txt".into()), folder: false, at: None });
        b.answer(&back, End::Done, Some("/arcane/home/é b.txt"));
        let got = heard(&mut b, 0);
        assert_eq!((&*got[0].path, &*got[0].member, &*got[0].to), (&*request, "Response", &*me));
        assert_eq!(got[0].body[0], Val::u(0));
        assert_eq!(got[0].body[1].get("uris"), Some(&Val::A("s".into(), vec![Val::s("file:///arcane/home/%C3%A9%20b.txt")])));
        // Once only.
        b.answer(&back, End::Refused, None);
        assert!(heard(&mut b, 0).is_empty());
        // Not without end.
        let link = || call(PORTAL, DESK_PATH, "org.freedesktop.portal.OpenURI.OpenURI", vec![Val::s(""), Val::s("https://a.b/"), Val::dict(vec![])]);
        for _ in 0..ASKS {
            assert_eq!(ask(&mut b, 0, link())[0].kind, RETURN);
        }
        assert_eq!(ask(&mut b, 0, link())[0].kind, ERROR);
        assert_eq!(b.asks.len(), ASKS);
        // It does not want to know any more: that one makes room.
        let Some(Ask::Link { back, .. }) = b.asks.pop() else { panic!() };
        let close = || call(PORTAL, &back.request, "org.freedesktop.portal.Request.Close", vec![]);
        joined(&mut b, 1);
        ask(&mut b, 1, close());
        assert!(b.waits(&back), "another's");
        assert_eq!(ask(&mut b, 0, close())[0].kind, RETURN);
        assert!(!b.waits(&back));
        assert_eq!(ask(&mut b, 0, link())[0].kind, RETURN);
    }

    #[test]
    fn the_settings_are_arcanes() {
        let mut b = Bus { accent: 0xff0000, ..Bus::default() };
        joined(&mut b, 0);
        let read = |name: &str, body| call(PORTAL, DESK_PATH, &format!("org.freedesktop.portal.Settings.{name}"), body);
        let scheme = || vec![Val::s("org.freedesktop.appearance"), Val::s("color-scheme")];
        assert_eq!(ask(&mut b, 0, read("Read", scheme()))[0].body, [Val::u(1).v().v()]);
        assert_eq!(ask(&mut b, 0, read("ReadOne", scheme()))[0].body, [Val::u(1).v()]);
        let all = ask(&mut b, 0, read("ReadAll", vec![Val::A("s".into(), vec![Val::s("org.freedesktop.*")])]));
        assert_eq!(all[0].body[0].get("org.freedesktop.appearance").unwrap().get("color-scheme"), Some(&Val::u(1)));
        assert_eq!(all[0].body[0].get("org.gnome.desktop.interface"), None);
        let one = Val::X('d', 1f64.to_bits());
        assert!(matches!(all[0].body[0].get("org.freedesktop.appearance").unwrap().get("accent-color"), Some(Val::Struct(c)) if c[0] == one));
    }

    #[test]
    fn the_network_only_if_it_has_it() {
        for net in [false, true] {
            let mut b = Bus { net, ..Bus::default() };
            joined(&mut b, 0);
            let m = call(PORTAL, DESK_PATH, "org.freedesktop.portal.ProxyResolver.Lookup", vec![Val::s("https://a.b/")]);
            let direct = [Val::A("s".into(), vec![Val::s("direct://")])];
            assert_eq!(ask(&mut b, 0, m)[0].body == direct, net);
            let m = call(PORTAL, DESK_PATH, "org.freedesktop.portal.NetworkMonitor.GetStatus", vec![]);
            assert_eq!(ask(&mut b, 0, m)[0].kind == ERROR, !net);
        }
    }

    #[test]
    fn who_it_is_may_come_later() {
        let mut b = Bus::default();
        assert!(b.receive(0, b"\0AUTH\r\nAUTH EXTERNAL\r\nDATA\r\n"));
        let mut said = vec![];
        b.flush(|_, d| {
            said.extend_from_slice(d);
            Some(d.len())
        });
        assert_eq!(said, format!("REJECTED EXTERNAL\r\nDATA\r\nOK {GUID}\r\n").as_bytes());
    }

    #[test]
    fn what_is_no_message_ends_it() {
        let mut b = Bus::default();
        joined(&mut b, 0);
        assert!(!b.receive(0, &[0; 32]));
        assert!(!b.receive(1, &[b'a'; 5000]));
        // Lines without end, whose answers it does not read.
        assert!((0..100).any(|_| !b.receive(2, &b"\r\n".repeat(50_000))));
        b.closed(2);
        // A name too long; a signature that is no signature.
        let long = "a.".repeat(200);
        let m = call(DBUS, "/", &format!("{DBUS}.RequestName"), vec![Val::s(&long), Val::u(0)]);
        joined(&mut b, 3);
        assert_eq!(ask(&mut b, 3, m)[0].kind, ERROR);
        let mut m = call(DBUS, "/", &format!("{DBUS}.GetId"), vec![Val::u(1)]).write();
        let at = m.windows(4).position(|w| w == [8, 1, b'g', 0]).unwrap();
        m[at + 2] = b's';
        assert!(!b.receive(3, &m));
    }
}
