//! Notifications, as `org.freedesktop.Notifications` and as the portal have
//! them, and programs that want the screen kept on.

use super::*;

/// What a request keeps, at most: more are refused.
const MOST: usize = 64;

/// jinxed's numbers for what became of a notification (`jinxed::notify`).
const PRESSED: u8 = 16;
const BODY: u8 = 18;

/// A notification that is there.
pub(super) struct Note {
    id: u32,
    to: String,
    /// The application's name for it, if it came by the portal.
    tag: Option<String>,
    /// What its buttons say when they are pressed, then the rest of it; and
    /// what goes with it.
    says: [Option<(String, Vec<Val>)>; 3],
}

/// One who wants the screen kept as it is, by the number or the request it
/// was given.
pub(super) struct Keep {
    to: String,
    by: Val,
}

/// jinxed takes a line for each thing.
fn line(out: &mut String, what: &str, value: &str) {
    for l in value.split(['\n', '\r']) {
        *out += &format!("{what}\t{}\n", l.replace('\t', " "));
        if what != "text" {
            break;
        }
    }
}

impl Bus {
    /// Sends one to jinxed; `old` is the one it takes the place of.
    fn note(&mut self, i: usize, what: String, app: &str, old: u32, tag: Option<String>, says: [Option<(String, Vec<Val>)>; 3]) -> Result<u32, (&'static str, String)> {
        let app = if self.app.is_empty() { app } else { &self.app };
        let mut text = String::new();
        line(&mut text, "who", if app.is_empty() { "a program" } else { app });
        if old != 0 {
            text += &format!("replace\t{old}\n");
        }
        text += &what;
        // What jinxed reads at most.
        let mut end = text.len().min(4096);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let id = self.desk.notify(&text[..end]).ok_or_else(|| ("LimitsExceeded", String::from("too many notifications: wait a little")))?;
        self.notes.retain(|n| n.id != id);
        if self.notes.len() == MOST {
            self.notes.remove(0);
        }
        let to = self.clients[i].name.clone();
        self.notes.push(Note { id, to, tag, says });
        Ok(id)
    }

    /// `org.freedesktop.Notifications`.
    pub(super) fn notifications(&mut self, i: usize, m: &Message) -> Answer {
        match &*m.member {
            "GetCapabilities" => Ok(vec![Val::A("s".into(), ["actions", "body", "persistence"].map(Val::s).into())]),
            "GetServerInformation" => Ok(["arcane", "arcane", "1", "1.2"].map(Val::s).into()),
            "CloseNotification" => {
                let Some(Val::I('u', id)) = m.body.first() else { return Err(wrong()) };
                self.desk.close_notification(*id);
                Ok(vec![])
            }
            "Notify" => {
                let [Val::S('s', app), Val::I('u', old), Val::S('s', _), Val::S('s', title), Val::S('s', body), Val::A(_, actions), hints @ Val::A(..), Val::I('i', ms)] = &m.body[..] else { return Err(wrong()) };
                let mut text = String::new();
                // Less than 0: as jinxed likes.
                if let ms @ 0.. = *ms as i32 {
                    text += &format!("ms\t{ms}\n");
                }
                if hints.get("urgency") == Some(&Val::Y(2)) {
                    text += "urgent\n";
                }
                if hints.get("transient") == Some(&Val::B(true)) {
                    text += "passing\n";
                }
                let mut says = [None, None, None];
                let mut buttons = 0;
                for (key, label) in actions.chunks_exact(2).filter_map(|p| Some((p[0].str()?, p[1].str()?))) {
                    let key = (String::from(key), vec![]);
                    if key.0 == "default" {
                        text += "default\n";
                        says[2] = Some(key);
                    } else if buttons < 2 {
                        line(&mut text, "button", &label.chars().take(64).collect::<String>());
                        says[buttons] = Some(key);
                        buttons += 1;
                    }
                }
                line(&mut text, "title", &title.chars().take(200).collect::<String>());
                line(&mut text, "text", &body.chars().take(400).collect::<String>());
                let app: String = app.chars().take(64).collect();
                Ok(vec![Val::u(self.note(i, text, &app, *old, None, says)?)])
            }
            what => unknown(what),
        }
    }

    /// `org.freedesktop.portal.Notification`.
    pub(super) fn portal_notification(&mut self, i: usize, m: &Message) -> Answer {
        let tag = String::from(m.text(0).filter(|t| t.len() <= NAME).ok_or_else(wrong)?);
        let me = &self.clients[i].name;
        let old = self.notes.iter().find(|n| n.tag.as_ref() == Some(&tag) && n.to == *me).map_or(0, |n| n.id);
        match &*m.member {
            "AddNotification" => {
                let what = m.body.get(1).ok_or_else(wrong)?;
                let get = |key: &str| what.get(key).and_then(Val::str).unwrap_or("");
                let mut text = String::new();
                if get("priority") == "urgent" {
                    text += "urgent\n";
                }
                let mut says = [None, None, None];
                if what.get("default-action").is_some() {
                    text += "default\n";
                    says[2] = Some((get("default-action").into(), what.get("default-action-target").cloned().into_iter().collect()));
                }
                if let Some(Val::A(_, all)) = what.get("buttons") {
                    for (b, place) in all.iter().zip(&mut says[..2]) {
                        let get = |key: &str| b.get(key).and_then(Val::str).unwrap_or("");
                        line(&mut text, "button", &get("label").chars().take(64).collect::<String>());
                        *place = Some((get("action").into(), b.get("target").cloned().into_iter().collect()));
                    }
                }
                line(&mut text, "title", &get("title").chars().take(200).collect::<String>());
                line(&mut text, "text", &get("body").chars().take(400).collect::<String>());
                self.note(i, text, "", old, Some(tag), says)?;
                Ok(vec![])
            }
            "RemoveNotification" => {
                if old != 0 {
                    self.desk.close_notification(old);
                }
                Ok(vec![])
            }
            what => unknown(what),
        }
    }

    /// jinxed says what became of notification `id`.
    pub fn happened(&mut self, id: u32, what: u8) {
        let Some(at) = self.notes.iter().position(|n| n.id == id) else { return };
        let Note { to, tag, says, .. } = &self.notes[at];
        let (to, tag) = (to.clone(), tag.clone());
        const PATH: &str = "/org/freedesktop/Notifications";
        if (PRESSED..=BODY).contains(&what) {
            let Some((action, target)) = says[(what - PRESSED) as usize].clone() else { return };
            match tag {
                None => self.signal(DESK, PATH, NOTES, "ActionInvoked", &to, vec![Val::u(id), Val::s(&action)]),
                Some(tag) => {
                    let target = Val::A("v".into(), target.into_iter().map(Val::v).collect());
                    self.signal(DESK, DESK_PATH, "org.freedesktop.portal.Notification", "ActionInvoked", &to, vec![Val::s(&tag), Val::s(&action), target]);
                }
            }
            return;
        }
        self.notes.remove(at);
        if tag.is_none() {
            self.signal(DESK, PATH, NOTES, "NotificationClosed", &to, vec![Val::u(id), Val::u(what as u32)]);
        }
    }

    /// `org.freedesktop.ScreenSaver`, what players ask outside of a portal.
    pub(super) fn screen_saver(&mut self, i: usize, m: &Message) -> Answer {
        match (&*m.member, m.body.first()) {
            ("Inhibit", Some(Val::S('s', _))) => {
                let by = Val::u(self.next_serial());
                self.keep(i, by.clone())?;
                Ok(vec![by])
            }
            ("UnInhibit", Some(by @ Val::I('u', _))) => {
                self.let_go(i, by);
                Ok(vec![])
            }
            ("GetActive", _) => {
                self.look();
                Ok(vec![Val::B(self.locked)])
            }
            (what, _) => unknown(what),
        }
    }

    pub(super) fn keep(&mut self, i: usize, by: Val) -> Result<(), (&'static str, String)> {
        if self.keeps.len() == MOST {
            return Err(("LimitsExceeded", "too many keep the screen on".into()));
        }
        let to = self.clients[i].name.clone();
        self.keeps.push(Keep { to, by });
        self.look();
        Ok(())
    }

    /// What client `i` was given as `by` is over.
    pub(super) fn let_go(&mut self, i: usize, by: &Val) {
        let me = self.clients[i].name.clone();
        self.kept(|k| k.to != me || k.by != *by);
    }

    /// Those that `stay` still want the screen on.
    pub(super) fn kept(&mut self, stay: impl FnMut(&Keep) -> bool) {
        let before = self.keeps.len();
        self.keeps.retain(stay);
        if self.keeps.is_empty() && before > 0 {
            self.look();
        }
    }

    pub(super) fn forget(&mut self, name: &str) {
        self.notes.retain(|n| n.to != name);
        self.monitors.retain(|(to, ..)| to != name);
        self.kept(|k| k.to != name);
    }

    /// Does someone want to hear when the screen locks?
    pub fn watched(&self) -> bool {
        !self.monitors.is_empty() || self.clients.iter().any(|c| c.hears_lock)
    }

    /// Tells jinxed whether the screen is kept on, looks whether it is locked,
    /// and tells them.
    pub fn look(&mut self) {
        let now = self.desk.keep_screen(!self.keeps.is_empty());
        let new = core::mem::replace(&mut self.locked, now) != now;
        if new {
            self.signal(DESK, "/org/freedesktop/ScreenSaver", SAVER, "ActiveChanged", "", vec![Val::B(now)]);
        }
        for i in 0..self.monitors.len() {
            if !core::mem::replace(&mut self.monitors[i].2, true) || new {
                let (to, session, _) = self.monitors[i].clone();
                let state = Val::dict(vec![("screensaver-active", Val::B(now)), ("session-state", Val::u(1))]);
                self.signal(DESK, DESK_PATH, "org.freedesktop.portal.Inhibit", "StateChanged", &to, vec![Val::S('o', session), state]);
            }
        }
    }
}
