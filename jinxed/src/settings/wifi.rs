//! The Wi-Fi page: what it shows of the adapter, and the network the user
//! chose with its name and password as they are typed. The password is only
//! ever shown as dots.

use core::fmt::Write;

use lang::{key, say, t};

use super::Effect;
use crate::crypto::wipe;
use crate::keyboard::Key;
use crate::wifi::known::Network;
use crate::wifi::station::{Near, State, Why};
use crate::wifi::{good_secret, Name, Secret, Security, MAX_NAME, MAX_SECRET};

/// Networks on the page.
/// shortcut: the best heard, until the page scrolls.
pub const SHOWN: usize = 8;
/// The signal of a known network that is not near.
pub const NOT_NEAR: i8 = i8::MIN;

/// What is known of the adapter and the networks.
#[derive(Clone, Copy)]
pub struct Air<'a> {
    /// Why no network can be joined, and what that is about (a file, a
    /// card's numbers).
    pub lack: Option<(&'static str, &'a str)>,
    pub on: bool,
    pub state: State,
    /// The network in use or being joined, and its signal.
    pub with: Option<(Name, i8)>,
    pub protection: &'static str,
    pub error: Option<(Name, Why)>,
    pub near: &'a [Near],
}

impl Air<'_> {
    pub const NONE: Air<'static> =
        Air { lack: Some(("no Wi-Fi card found", "")), on: true, state: State::Idle, with: None, protection: "", error: None, near: &[] };

    /// "on home (wpa3, -52 dBm)", in the language in use.
    pub fn say(&self, out: &mut dyn Write) -> core::fmt::Result {
        match (self.state, self.with, self.error) {
            (State::Off, ..) => out.write_str(t!("wi-fi is off")),
            (State::Online, Some((name, signal)), _) => say!(out, "on {} ({}, {} dBm)", name, if self.protection == "unprotected" { t!("unprotected") } else { self.protection }, signal),
            (State::Joining, Some((name, _)), _) => say!(out, "joining {}", name),
            (_, _, Some((name, why))) => say!(out, "not on {}: {}", name, lang::tr(why.text())),
            _ => out.write_str(t!("looking for networks")),
        }
    }
}

/// One line of text as it is typed.
pub struct Line<const N: usize> {
    b: [u8; N],
    len: usize,
}

impl<const N: usize> Line<N> {
    pub(super) const EMPTY: Self = Line { b: [0; N], len: 0 };

    pub fn get(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }

    pub(super) fn put(&mut self, c: char) {
        let mut b = [0; 4];
        let c = c.encode_utf8(&mut b).as_bytes();
        if let Some(to) = self.b.get_mut(self.len..self.len + c.len()) {
            to.copy_from_slice(c);
            self.len += c.len();
        }
    }

    pub(super) fn back(&mut self) {
        self.len = self.get().char_indices().next_back().map_or(0, |(i, _)| i);
    }

    pub fn clear(&mut self) {
        wipe(&mut self.b);
        self.len = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chosen {
    Near(Near),
    /// One that does not say its name.
    Hidden,
}

pub struct Form {
    pub chosen: Option<Chosen>,
    pub name: Line<MAX_NAME>,
    pub secret: Line<MAX_SECRET>,
    /// The keys go to the name, not to the password.
    pub at_name: bool,
    pub note: &'static str,
}

impl Form {
    pub const fn new() -> Form {
        Form { chosen: None, name: Line::EMPTY, secret: Line::EMPTY, at_name: false, note: "" }
    }

    pub fn clear(&mut self) {
        self.choose(None);
    }

    pub fn choose(&mut self, c: Option<Chosen>) {
        self.name.clear();
        self.secret.clear();
        self.chosen = c;
        self.at_name = c == Some(Chosen::Hidden);
        self.note = "";
    }

    pub fn asks_name(&self) -> bool {
        self.chosen == Some(Chosen::Hidden)
    }

    /// Whether the network chosen can have a password.
    pub fn asks_secret(&self) -> bool {
        match self.chosen {
            Some(Chosen::Near(n)) => !matches!(n.security, Security::Open | Security::Other),
            Some(Chosen::Hidden) => true,
            None => false,
        }
    }

    /// The network chosen as it is now: it may be in use meanwhile.
    pub fn now(&self, near: &[Near]) -> Option<Near> {
        let Some(Chosen::Near(was)) = self.chosen else { return None };
        Some(near.iter().find(|n| n.name == was.name && (n.security == Security::Open) == (was.security == Security::Open)).copied().unwrap_or(Near { used: false, ..was }))
    }

    /// A key for the fields; None if there is no field for it.
    pub fn key(&mut self, k: Key) -> Option<Effect> {
        if !self.asks_secret() {
            return None;
        }
        self.note = "";
        match k {
            Key::Enter if self.at_name => self.at_name = false,
            Key::Enter => return Some(self.join()),
            Key::Tab => self.at_name = self.asks_name() && !self.at_name,
            Key::Escape => self.clear(),
            Key::Backspace if self.at_name => self.name.back(),
            Key::Backspace => self.secret.back(),
            Key::Char(c) if self.at_name && !c.is_control() => self.name.put(c),
            Key::Char(c) if !self.at_name && (' '..='~').contains(&c) => self.secret.put(c),
            _ => {}
        }
        Some(Effect::Redraw)
    }

    pub fn join(&mut self) -> Effect {
        let typed = self.secret.get().as_bytes();
        let (name, known, open, hidden) = match self.chosen {
            Some(Chosen::Near(Near { security: Security::Other, .. })) => {
                self.note = key!("this kind of protection is not supported");
                return Effect::Redraw;
            }
            Some(Chosen::Near(n)) => (n.name, n.known, n.security == Security::Open, false),
            Some(Chosen::Hidden) => (Name::new(self.name.get().as_bytes()).unwrap_or(Name::EMPTY), false, typed.is_empty(), true),
            None => return Effect::None,
        };
        if name.get().is_empty() {
            self.note = key!("the network's name first");
            self.at_name = true;
            return Effect::Redraw;
        }
        // Without one typed, the one known is used.
        if !(typed.is_empty() && (known || open) || good_secret(typed)) {
            self.note = key!("a password has 8 to 63 characters");
            return Effect::Redraw;
        }
        let Some(secret) = Secret::new(typed) else { return Effect::Redraw };
        self.clear();
        Effect::Join(Network { name, secret, only_wpa3: false, hidden })
    }
}

impl Default for Form {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(security: Security, known: bool) -> Option<Chosen> {
        Some(Chosen::Near(Near { name: Name::new(b"home").unwrap(), signal: -50, channel: 1, security, known, used: false }))
    }

    fn type_in(f: &mut Form, s: &str) -> Option<Effect> {
        s.chars().map(|c| f.key(if c == '\n' { Key::Enter } else { Key::Char(c) })).last().unwrap()
    }

    fn net(name: &str, secret: &str, hidden: bool) -> Option<Effect> {
        Some(Effect::Join(Network { name: Name::new(name.as_bytes()).unwrap(), secret: Secret::new(secret.as_bytes()).unwrap(), only_wpa3: false, hidden }))
    }

    #[test]
    fn a_password_is_typed_and_leaves_no_trace() {
        let mut f = Form::new();
        assert_eq!(f.key(Key::Char('x')), None, "nothing chosen");
        f.choose(near(Security::Wpa2, false));
        assert_eq!(type_in(&mut f, "short\n"), Some(Effect::Redraw));
        assert!(!f.note.is_empty());
        assert_eq!(type_in(&mut f, "er one\n"), net("home", "shorter one", false));
        assert!(f.chosen.is_none() && f.secret.b == [0; MAX_SECRET]);
        // A known one needs none, one of another kind is not joined.
        f.choose(near(Security::Wpa3, true));
        assert_eq!(Some(f.join()), net("home", "", false));
        f.choose(near(Security::Other, false));
        assert_eq!((f.join(), f.key(Key::Char('x'))), (Effect::Redraw, None));
        f.choose(near(Security::Open, false));
        assert_eq!(Some(f.join()), net("home", "", false));
        assert_eq!(f.join(), Effect::None);
    }

    #[test]
    fn a_hidden_network() {
        let mut f = Form::new();
        f.choose(Some(Chosen::Hidden));
        type_in(&mut f, "caf\u{e9}\u{e9}");
        f.key(Key::Backspace);
        assert_eq!(type_in(&mut f, "\npassword\n"), net("caf\u{e9}", "password", true));
        f.choose(Some(Chosen::Hidden));
        f.key(Key::Tab);
        assert_eq!(f.key(Key::Enter), Some(Effect::Redraw));
        assert!(f.at_name, "no name yet");
        type_in(&mut f, &"\u{e9}".repeat(40));
        assert_eq!(f.name.get().len(), MAX_NAME);
    }
}
