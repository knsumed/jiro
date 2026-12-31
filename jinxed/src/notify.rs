//! Notifications: the small boxes (toasts) in the corner by the clock, and
//! the list of the last ones behind the taskbar's bell. Here is what they
//! are and what happens to them; `draw` has where they go and how they
//! look, and jinxed's `ui::notes` the rest.
//!
//! A program sends one as text, a line for each thing:
//!
//! ```text
//! title   Download finished
//! text    linux.iso, 2 GiB        (more lines: more text)
//! button  open                    (two at most)
//! default                         (a click on it is an answer too)
//! urgent                          (shown whatever, until it is clicked)
//! ms      8000                    (how long it shows; 0: as long as it can)
//! replace 12                      (takes the place of that one)
//! passing                         (not kept in the list)
//! who     Firefox                 (for the desktop's services only)
//! ```
//!
//! with a tab after the first word. None of it is trusted: what jinxed's font
//! does not have is replaced, everything has a longest size, and a program
//! that sends too many is refused.
//!
//! A toast that showed long enough goes to the list, where it can still be
//! answered; one that was answered, closed or taken back is forgotten.

use crate::latin;

pub mod draw;

/// Notifications kept, the oldest forgotten first.
pub const KEPT: usize = 32;
/// Toasts on the screen at once: the others wait.
pub const SHOWN: usize = 3;
/// The longest text of a notification a program may send.
pub const TEXT_MAX: usize = 4096;
/// How long a toast shows, if it does not say, and at most.
const SHOWS_MS: u64 = 6000;
const LONGEST_MS: u64 = 60_000;
/// How many a program may send at once, then one each `EVERY_MS`; and all
/// of them together.
const BURST: u32 = 8;
const BURST_ALL: u32 = 24;
const EVERY_MS: u64 = 1000;
const EVERY_ALL_MS: u64 = 250;
const SENDERS: usize = 16;
/// What waits to be heard by the programs, and by one of them.
const EVENTS: usize = 4 * KEPT;
const EVENTS_EACH: usize = KEPT;

/// Why a notification is over, as D-Bus numbers it (expired: only one that
/// is not kept).
pub const EXPIRED: u8 = 1;
pub const DISMISSED: u8 = 2;
pub const CLOSED: u8 = 3;
/// It was forgotten for a newer one.
pub const FORGOTTEN: u8 = 4;
/// `PRESSED + 0` and `+ 1`: its buttons; `PRESSED + BODY`: the rest of it.
pub const PRESSED: u8 = 16;
pub const BODY: u8 = 2;

/// How long a question must be in sight before its button lets anything in.
const SETTLE_MS: u64 = 1000;

/// Text of jinxed's font, N bytes at most; all zeros is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Line<N> {
    pub const EMPTY: Self = Line { b: [0; N], n: 0 };

    /// `s` as it can be shown: what the font lacks is `?`, what shows
    /// nothing (or turns text around) is left out, spaces come one at a
    /// time. `lines`: new lines stay.
    pub fn new(s: &str, lines: bool) -> Self {
        let mut l = Self::EMPTY;
        l.add(s, lines);
        l
    }

    /// Adds `c`; false (and "…" at the end, once) if there is no room.
    fn put(&mut self, c: char) -> bool {
        const MORE: &str = "…";
        if self.n + c.len_utf8() > N - MORE.len() {
            if !self.as_str().ends_with(MORE) {
                self.b[self.n..self.n + MORE.len()].copy_from_slice(MORE.as_bytes());
                self.n += MORE.len();
            }
            return false;
        }
        self.n += c.encode_utf8(&mut self.b[self.n..]).len();
        true
    }

    fn add(&mut self, s: &str, lines: bool) {
        for c in s.chars() {
            let c = match c {
                '\n' if lines => '\n',
                '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' => continue,
                c if c.is_whitespace() || c.is_control() => ' ',
                c => latin::code(c).map_or('?', latin::letter),
            };
            // No space at the start, nor after another.
            if matches!(c, ' ' | '\n') && matches!(self.b[..self.n].last(), None | Some(b' ' | b'\n')) {
                continue;
            }
            if !self.put(c) {
                return;
            }
        }
        while matches!(self.b[..self.n].last(), Some(b' ' | b'\n')) {
            self.n -= 1;
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Only in the list.
    Past,
    /// Its turn to show has not come.
    Waiting,
    Shown,
}

#[derive(Clone, Copy)]
pub struct Note {
    pub id: u32,
    /// The task that hears what becomes of it; 0: nobody.
    from: u32,
    pub who: Line<40>,
    pub title: Line<96>,
    pub text: Line<256>,
    buttons: [Line<24>; 2],
    /// jinxed's own, and the file or folder its button opens (a path as it
    /// is), or `window N`, or `firewall N`.
    own: bool,
    open: Line<96>,
    /// "14:32"
    pub time: [u8; 5],
    pub urgent: bool,
    /// A click on it, not on a button, is an answer.
    body: bool,
    passing: bool,
    state: State,
    /// How long it shows, 0 being until it is clicked, and since when.
    ms: u64,
    since: u64,
}

const NONE: Note = Note {
    id: 0,
    from: 0,
    who: Line::EMPTY,
    title: Line::EMPTY,
    text: Line::EMPTY,
    buttons: [Line::EMPTY; 2],
    own: false,
    open: Line::EMPTY,
    time: [0; 5],
    urgent: false,
    body: false,
    passing: false,
    state: State::Past,
    ms: 0,
    since: 0,
};

impl Note {
    pub fn buttons(&self) -> impl Iterator<Item = &str> {
        self.buttons.iter().map(Line::as_str).filter(|b| !b.is_empty())
    }

    /// Whose it is: each has its share of the screen and of the list.
    fn sender(&self) -> (u32, bool) {
        (self.from, self.own)
    }

    /// What its button opens, if it is jinxed's own.
    pub fn opens(&self) -> &str {
        self.open.as_str()
    }

    /// It comes before the others.
    fn first(&self) -> bool {
        self.urgent || self.own
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No title and no text, or not text of a notification.
    Bad,
    TooMany,
}

/// How many a sender may still send, and since when it is counted.
#[derive(Clone, Copy)]
struct Sender {
    task: u32,
    left: u32,
    at: u64,
}

impl Sender {
    /// Takes one, of `burst` at most, with one more each `every` ms.
    fn take(&mut self, burst: u32, every: u64, now: u64) -> bool {
        let more = now.saturating_sub(self.at) / every;
        if more > 0 {
            self.left = burst.min(self.left.saturating_add(more.min(burst as u64) as u32));
            self.at += more * every;
        }
        self.left > 0 && {
            self.left -= 1;
            true
        }
    }
}

/// All of them; zeros are none.
pub struct Notes {
    /// The oldest first.
    list: [Note; KEPT],
    n: usize,
    last_id: u32,
    /// Those that came since the list was looked at.
    pub unread: u32,
    senders: [Sender; SENDERS],
    all: Sender,
    /// `(task, notification, what)`.
    events: [(u32, u32, u8); EVENTS],
    ne: usize,
    /// Some moved since `settle`, and when the last ones did.
    stirred: bool,
    settled: u64,
}

impl Default for Notes {
    fn default() -> Self {
        Self::new()
    }
}

impl Notes {
    pub const fn new() -> Notes {
        const S: Sender = Sender { task: 0, left: 0, at: 0 };
        Notes { list: [NONE; KEPT], n: 0, last_id: 0, unread: 0, senders: [S; SENDERS], all: S, events: [(0, 0, 0); EVENTS], ne: 0, stirred: false, settled: 0 }
    }

    /// Oldest first.
    pub fn all(&self) -> &[Note] {
        &self.list[..self.n]
    }

    /// Those on the screen, the oldest first.
    pub fn shown(&self) -> impl Iterator<Item = &Note> {
        self.all().iter().filter(|n| n.state == State::Shown)
    }

    fn at(&self, id: u32) -> Option<usize> {
        self.all().iter().position(|n| n.id == id)
    }

    /// May `task` send one more?
    fn may_send(&mut self, task: u32, now: u64) -> bool {
        let i = self.senders.iter().position(|s| s.task == task).unwrap_or_else(|| {
            // Whoever was silent the longest is forgotten.
            let i = (0..SENDERS).min_by_key(|&i| self.senders[i].at).unwrap_or(0);
            self.senders[i] = Sender { task, left: BURST, at: now };
            i
        });
        if self.all.at == 0 {
            self.all = Sender { task: 0, left: BURST_ALL, at: now };
        }
        self.senders[i].take(BURST, EVERY_MS, now) && self.all.take(BURST_ALL, EVERY_ALL_MS, now)
    }

    /// `text` from the program `task`, called `name`. `service`: it speaks
    /// for others, and may say for whom. Its number.
    pub fn send(&mut self, task: u32, name: &str, service: bool, text: &str, time: [u8; 5], now: u64) -> Result<u32, Refused> {
        if text.len() > TEXT_MAX {
            return Err(Refused::Bad);
        }
        let mut note = Note { from: task, who: Line::new(name, false), time, ms: SHOWS_MS, ..NONE };
        let mut replace = 0;
        for l in text.lines() {
            let (key, value) = l.split_once('\t').unwrap_or((l, ""));
            match key {
                "title" => note.title = Line::new(value, false),
                "text" => {
                    if !note.text.is_empty() {
                        note.text.put('\n');
                    }
                    note.text.add(value, false);
                }
                "button" => {
                    if let Some(b) = note.buttons.iter_mut().find(|b| b.is_empty()) {
                        *b = Line::new(if value.trim().is_empty() { "ok" } else { value }, false);
                    }
                }
                "default" => note.body = true,
                "urgent" => note.urgent = true,
                "passing" => note.passing = true,
                "ms" => note.ms = value.parse::<u64>().map_err(|_| Refused::Bad)?.min(LONGEST_MS),
                "replace" => replace = value.parse().map_err(|_| Refused::Bad)?,
                "who" if service => note.who = Line::new(value, false),
                _ => {}
            }
        }
        if note.title.is_empty() && note.text.is_empty() {
            return Err(Refused::Bad);
        }
        if note.urgent && !text.lines().any(|l| l.starts_with("ms\t")) {
            note.ms = 0;
        } else if note.ms == 0 && !note.urgent {
            note.ms = LONGEST_MS;
        }
        if !self.may_send(task, now) {
            return Err(Refused::TooMany);
        }
        Ok(self.put(note, replace, now))
    }

    /// One of jinxed's own; its button opens `open`, if that is something.
    pub fn own(&mut self, title: &str, text: &str, button: &str, open: &str, time: [u8; 5], now: u64) -> u32 {
        let mut path = Line::EMPTY;
        let button = if open.len() <= path.b.len() { button } else { "" };
        if !button.is_empty() {
            path.b[..open.len()].copy_from_slice(open.as_bytes());
            path.n = open.len();
        }
        let buttons = [Line::new(button, false), Line::EMPTY];
        let note = Note { who: Line::new("arcane", false), title: Line::new(title, false), text: Line::new(text, true), buttons, own: true, open: path, time, ms: SHOWS_MS, ..NONE };
        self.put(note, 0, now)
    }

    /// The window `open` names, `title`, has a question of a program's, and
    /// waits behind the others: told of whatever, until it goes.
    pub fn question(&mut self, title: &str, open: &str, time: [u8; 5], now: u64) {
        let id = self.own(lang::t!("a program asks"), title, lang::t!("look"), open, time, now);
        if let Some(i) = self.at(id) {
            (self.list[i].urgent, self.list[i].ms) = (true, 0);
        }
    }

    fn put(&mut self, mut note: Note, replace: u32, now: u64) -> u32 {
        // Only its own.
        let old = self.at(replace).filter(|&i| replace != 0 && note.from != 0 && self.list[i].from == note.from);
        if let Some(i) = old {
            note.id = replace;
            // As tall as before, it moves no other: one that shows how far
            // something is changes all the time.
            self.stirred |= draw::toast_h(&self.list[i]) != draw::toast_h(&note);
            if self.list[i].state == State::Shown {
                (note.state, note.since) = (State::Shown, now);
                self.list[i] = note;
                return replace;
            }
            self.forget(i);
        } else {
            self.last_id = self.last_id.wrapping_add(1).max(1);
            note.id = self.last_id;
        }
        if self.n == KEPT {
            // The oldest of who has the most: one that was seen, if it can
            // be. jinxed's own wait to be seen whatever comes.
            let i = (0..self.n).min_by_key(|&i| {
                let n = &self.list[i];
                let has = self.all().iter().filter(|o| o.sender() == n.sender()).count();
                let waits = n.state == State::Waiting;
                (waits && n.own, KEPT - has, waits && n.first(), n.state as u8)
            });
            self.over(i.unwrap_or(0), FORGOTTEN);
        }
        (note.state, note.since) = (State::Waiting, now);
        self.list[self.n] = note;
        self.n += 1;
        self.stirred = true;
        self.unread = self.unread.saturating_add(1);
        note.id
    }

    fn forget(&mut self, i: usize) {
        self.stirred = true;
        self.list.copy_within(i + 1..self.n, i);
        self.n -= 1;
        self.unread = self.unread.min(self.n as u32);
    }

    fn tell(&mut self, to: u32, id: u32, what: u8) {
        if to == 0 {
            return;
        }
        let its = self.events[..self.ne].iter().filter(|e| e.0 == to).count();
        if its == EVENTS_EACH || self.ne == EVENTS {
            // It does not listen: the oldest is lost.
            let old = self.events[..self.ne].iter().position(|e| its < EVENTS_EACH || e.0 == to).unwrap_or(0);
            self.events.copy_within(old + 1..self.ne, old);
            self.ne -= 1;
        }
        self.events[self.ne] = (to, id, what);
        self.ne += 1;
    }

    /// The one at `i` goes, for `why`.
    fn over(&mut self, i: usize, why: u8) {
        let Note { from, id, .. } = self.list[i];
        self.tell(from, id, why);
        self.forget(i);
    }

    /// The one at `i` does not show any more: it is in the list, if it is
    /// kept.
    fn hide(&mut self, i: usize) {
        self.stirred = true;
        self.list[i].state = State::Past;
        if self.list[i].passing {
            self.over(i, EXPIRED);
        }
    }

    /// `task` takes back its own. False: it is over already, or another's.
    pub fn close(&mut self, task: u32, id: u32) -> bool {
        let Some(i) = self.at(id).filter(|&i| self.list[i].from == task && !self.list[i].own) else { return false };
        self.over(i, CLOSED);
        true
    }

    /// jinxed's own that opens `open` is not needed any more. True if there
    /// was one.
    pub fn close_own(&mut self, open: &str) -> bool {
        let i = self.all().iter().position(|n| n.own && n.open.as_str() == open);
        i.map(|i| self.forget(i)).is_some()
    }

    /// The one that opens `open`, if it is still there.
    pub fn of_own(&self, open: &str) -> Option<&Note> {
        self.all().iter().find(|n| n.own && n.open.as_str() == open)
    }

    /// Did `id` just come, or come in sight? A click on it then may have been
    /// for what was there before.
    pub fn just_came(&self, id: u32, now: u64) -> bool {
        self.stirred || self.at(id).is_some_and(|i| now < self.list[i].since.max(self.settled) + SETTLE_MS)
    }

    /// Before the notes are looked at or drawn at `now`: those that slid are
    /// in their new places from now on.
    pub fn settle(&mut self, now: u64) {
        if core::mem::take(&mut self.stirred) {
            self.settled = now;
        }
    }

    /// The user is done with one.
    pub fn dismiss(&mut self, id: u32) {
        if let Some(i) = self.at(id) {
            self.over(i, DISMISSED);
        }
    }

    /// The user pressed button `which` of one (`BODY`: the rest of it): the
    /// path to open, if it is one of jinxed's.
    pub fn press(&mut self, id: u32, which: u8) -> Option<Line<96>> {
        let n = self.list[self.at(id)?];
        if which != BODY || n.body {
            self.tell(n.from, id, PRESSED + which);
        }
        self.dismiss(id);
        Some(n.open).filter(|o| !o.is_empty())
    }

    /// What happened to one of `task`'s: its number, and what.
    pub fn next_event(&mut self, task: u32) -> Option<(u32, u8)> {
        let i = self.events[..self.ne].iter().position(|e| e.0 == task)?;
        let (_, id, what) = self.events[i];
        self.events.copy_within(i + 1..self.ne, i);
        self.ne -= 1;
        Some((id, what))
    }

    pub fn has_event(&self, task: u32) -> bool {
        self.events[..self.ne].iter().any(|e| e.0 == task)
    }

    /// `task` is gone: its notifications stay, and nobody hears of them.
    pub fn ended(&mut self, task: u32) {
        if task == 0 {
            return;
        }
        while self.next_event(task).is_some() {}
        for n in self.list[..self.n].iter_mut().filter(|n| n.from == task) {
            (n.from, n.body, n.buttons) = (0, false, [Line::EMPTY; 2]);
        }
    }

    /// How many toasts of the sender of `n` show.
    fn shows(&self, n: &Note) -> usize {
        self.shown().filter(|s| s.sender() == n.sender()).count()
    }

    /// The next to show. In turn, of what comes first and then of the rest:
    /// whoever shows the least.
    fn next(&self) -> Option<usize> {
        let waiting = (0..self.n).filter(|&i| self.list[i].state == State::Waiting);
        waiting.min_by_key(|&i| (!self.list[i].first(), self.shows(&self.list[i])))
    }

    /// When a toast goes by itself: sooner if others wait. An urgent one
    /// stays, but only one of each sender's while another's wait.
    fn until(&self, n: &Note) -> Option<u64> {
        let waits = self.all().iter().any(|w| w.state == State::Waiting && (!n.urgent || w.sender() != n.sender()));
        let kept = n.urgent && self.shown().find(|s| s.urgent && s.sender() == n.sender()).is_some_and(|s| s.id == n.id);
        let ms = if n.ms == 0 { u64::MAX } else { n.ms };
        let ms = if waits && !kept { ms.min(SHOWS_MS) } else { ms };
        n.since.checked_add(ms)
    }

    /// Time went by, with the toasts in sight: those that showed long
    /// enough go (not `held`, the one under the pointer), others come.
    /// `quiet`: only what is urgent shows. True if something changed.
    pub fn tick(&mut self, now: u64, quiet: bool, held: Option<u32>) -> bool {
        let mut changed = false;
        while let Some(i) = self.all().iter().position(|n| quiet && matches!(n.state, State::Waiting | State::Shown) && !n.urgent) {
            changed |= self.list[i].state == State::Shown;
            self.hide(i);
        }
        while let Some(i) = self.all().iter().position(|n| n.state == State::Shown && held != Some(n.id) && self.until(n).is_some_and(|t| t <= now)) {
            self.hide(i);
            changed = true;
        }
        while let Some(mut i) = self.next() {
            if self.shown().count() == SHOWN {
                // The first urgent one of a sender, or of jinxed's, does not
                // wait: one that is neither makes room.
                let n = &self.list[i];
                let room = self.shown().filter(|s| !s.first() && held != Some(s.id)).min_by_key(|s| SHOWN - self.shows(s)).map(|s| s.id);
                let Some(at) = room.filter(|_| n.first() && self.shows(n) == 0).and_then(|id| self.at(id)) else { break };
                let id = n.id;
                self.hide(at);
                i = self.at(id).unwrap_or(0);
            }
            (self.list[i].state, self.list[i].since) = (State::Shown, now);
            (self.stirred, changed) = (true, true);
        }
        changed
    }

    /// When `tick` has something to do again.
    pub fn next_due(&self) -> Option<u64> {
        let waits = self.all().iter().any(|n| n.state == State::Waiting) && self.shown().count() < SHOWN;
        if waits { Some(0) } else { self.shown().filter_map(|n| self.until(n)).min() }
    }

    /// Empties the list, and the screen.
    pub fn clear(&mut self) {
        for i in (0..self.n).rev() {
            self.over(i, DISMISSED);
        }
    }
}

/// The mouse button, down on something of the notifications' or on the rest
/// of the desktop: whoever it went down on has it until it is up.
#[derive(Default)]
pub struct Button {
    down: bool,
    ours: bool,
}

impl Button {
    pub const UP: Self = Button { down: false, ours: false };

    /// The button is `down` now, the pointer on something of theirs or not:
    /// is this for them, and did it go down just now?
    pub fn now(&mut self, down: bool, on: bool) -> (bool, bool) {
        let was = core::mem::replace(&mut self.down, down);
        if !was {
            self.ours = on;
        }
        (self.ours, down && !was)
    }

    /// It is down since before.
    pub fn held(&self) -> bool {
        self.down
    }
}

/// `s` in lines of at most `cols` letters, cut between words if it can be.
pub fn wrap(s: &str, cols: usize) -> impl Iterator<Item = &str> {
    let mut rest = s;
    core::iter::from_fn(move || {
        rest = rest.trim_start_matches(' ');
        if rest.is_empty() {
            return None;
        }
        let line = rest.split('\n').next().unwrap_or("");
        let end = match line.char_indices().nth(cols.max(1)) {
            None => line.len(),
            Some((cut, ' ')) => cut,
            Some((cut, _)) => line[..cut].rfind(' ').unwrap_or(cut),
        };
        let (now, after) = rest.split_at(end);
        rest = after.strip_prefix('\n').unwrap_or(after);
        Some(now.trim_end())
    })
}

#[cfg(test)]
mod tests;
