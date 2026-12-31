//! store: the window where Flatpak applications are found, installed,
//! updated and removed. What is offered and installed is read as `flat`
//! keeps it; the work is done by `flat` itself, run as `flat job ...`, which
//! says how it goes in a file.
//!
//! It opens on the applications most people want; the kinds are at the left.
//! Type to search; Enter or a click opens an application's page, which says
//! what it may do before it is installed.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p store --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use flat::catalogue::{self, Offer};
use flat::repo::{self, Host};
use flat::{menu, run, wants, JOB};
use jui::{button, key, look, ui, Button, Canvas, Event, Field, List, Next, Rect, CELL_H, CELL_W};

#[cfg(test)]
mod tests;

#[cfg(not(test))]
jrt::entry!(main);

#[cfg_attr(test, allow(dead_code))]
const FLAT: &str = "/arcane/system/programs/flat.jx";
/// The side of an application's picture.
const ICON: i32 = 48;
const ROW: i32 = ICON + 12;
/// The least a cell of the list is wide, and the kinds at the left.
const CELL: i32 = 300;
const SIDE: i32 = 150;
const SIDE_ROW: i32 = CELL_H + 12;
const LINE: i32 = CELL_H + 4;
const PAD: i32 = 10;
const BUTTON_H: i32 = CELL_H + 14;
/// The longest arguments a program can have.
const ARGS: usize = 287;

/// What is shown first: known by many (Flathub's own counts, December 2026),
/// and with nothing in them that is known not to work here.
const POPULAR: [&str; 24] = [
    "app.zen_browser.zen",
    "org.videolan.VLC",
    "org.libreoffice.LibreOffice",
    "org.gimp.GIMP",
    "org.telegram.desktop",
    "org.mozilla.thunderbird",
    "org.kde.krita",
    "org.inkscape.Inkscape",
    "org.keepassxc.KeePassXC",
    "org.audacityteam.Audacity",
    "org.kde.kdenlive",
    "org.blender.Blender",
    "org.qbittorrent.qBittorrent",
    "io.freetubeapp.FreeTube",
    "org.xfce.mousepad",
    "org.gnome.Calculator",
    "org.freecad.FreeCAD",
    "org.kicad.KiCad",
    "org.geany.Geany",
    "org.gnome.Chess",
    "net.supertuxkart.SuperTuxKart",
    "org.openttd.OpenTTD",
    "org.ppsspp.PPSSPP",
    "org.libretro.RetroArch",
];

/// What the left has: the popular ones, all, then a kind each
/// (`catalogue::KINDS`).
fn groups() -> [&'static str; 12] {
    [
        t!("Popular"),
        t!("All"),
        t!("Internet"),
        t!("Sound and video"),
        t!("Games"),
        t!("Pictures"),
        t!("Office"),
        t!("Education"),
        t!("Science"),
        t!("Programming"),
        t!("System"),
        t!("Tools"),
    ]
}

/// arcane as the window sees it (the tests have their own).
trait Os {
    fn files(&mut self) -> &mut dyn Host;
    /// Starts `flat ARGS`; `own`: it goes on when this window closes.
    fn start(&mut self, args: &str, own: bool) -> Option<u32>;
    fn ended(&mut self, task: u32) -> bool;
    fn time_ms(&mut self) -> u64;
}

/// An installed application.
struct Mine {
    /// What it may do.
    metadata: String,
    /// It, or its runtime, has a newer version.
    newer: bool,
}

/// A line of an application's page.
struct Line {
    text: String,
    colour: u32,
}

/// An application's page.
struct Page {
    offer: Offer<'static>,
    /// What `flat install` must find again (`wants::mark`); None: it cannot
    /// be installed.
    mark: Option<String>,
    /// Bytes to download.
    size: u64,
    words: Vec<(String, u32)>,
    /// `words` as wide as the window.
    lines: Vec<Line>,
    list: List,
}

/// What `flat` is doing.
struct Job {
    task: u32,
    /// Its own words, and how much of it is done, in percent.
    doing: String,
    part: i32,
    /// The user can start another one: it waits for this one.
    refresh: bool,
}

struct Store<O: Os> {
    os: O,
    /// All that is offered, by name.
    offers: Vec<Offer<'static>>,
    summary: Vec<u8>,
    mine: BTreeMap<String, Mine>,
    find: Field,
    /// The application asked for when it started, until its page shows.
    wanted: String,
    /// Which of `groups` is listed.
    group: usize,
    /// Only what is installed is listed.
    only_mine: bool,
    rows: Vec<Offer<'static>>,
    list: List,
    page: Option<Page>,
    icons: BTreeMap<String, Vec<u32>>,
    /// Pictures asked for: not twice.
    asked: BTreeSet<String>,
    /// The task that gets them.
    getting: Option<u32>,
    job: Option<Job>,
    /// The job after this one.
    next: Option<String>,
    /// How the last one ended.
    note: String,
    /// Remove was pressed: once more does it.
    sure: bool,
    looked: u64,
    w: i32,
    h: i32,
    accent: u32,
}

impl<O: Os> Store<O> {
    fn new(os: O, (w, h): (i32, i32), accent: u32, wanted: &str) -> Self {
        let mut s = Store {
            os,
            offers: Vec::new(),
            summary: Vec::new(),
            mine: BTreeMap::new(),
            find: Field::new(""),
            wanted: wanted.into(),
            group: 0,
            only_mine: false,
            rows: Vec::new(),
            list: List::grid(CELL, ROW),
            page: None,
            icons: BTreeMap::new(),
            asked: BTreeSet::new(),
            getting: None,
            job: None,
            next: None,
            note: String::new(),
            sure: false,
            looked: 0,
            w,
            h,
            accent,
        };
        s.read_offers();
        s.start("refresh".into());
        s
    }

    /// Reads what is offered: what the last `flat refresh` found.
    fn read_offers(&mut self) {
        self.summary = self.os.files().read(catalogue::SUMMARY).unwrap_or_default();
        let text = String::from_utf8(self.os.files().read(catalogue::FILE).unwrap_or_default()).unwrap_or_default();
        // Kept until the window closes: read twice at most.
        self.offers = catalogue::offers(text.leak()).collect();
        self.read_mine();
        if let Some(&o) = self.offers.iter().find(|o| o.id == self.wanted) {
            self.wanted.clear();
            self.open(o);
        }
    }

    fn read_mine(&mut self) {
        let host = self.os.files();
        self.mine.clear();
        for id in repo::folders(host, &format!("{}/app", repo::FLAT)) {
            let Some((_, metadata)) = run::version(host, &format!("{}/app/{id}", repo::FLAT)) else { continue };
            let names = [Some(format!("app/{id}/x86_64/stable")), repo::runtime_of(&metadata)];
            let newer = names.iter().flatten().any(|name| {
                let now = repo::folder(name).and_then(|f| repo::in_use(host, &f));
                let e = repo::entry(&self.summary, name);
                now.zip(e).is_some_and(|((commit, date), e)| e.date >= date && repo::hex(&e.commit) != commit)
            });
            self.mine.insert(id, Mine { metadata, newer });
        }
        self.search();
        if let Some((offer, top)) = self.page.as_ref().map(|p| (p.offer, p.list.top)) {
            self.open(self.offers.iter().find(|o| o.id == offer.id).copied().unwrap_or(offer));
            if let Some(p) = &mut self.page {
                p.list.top = top;
            }
        }
    }

    /// Lists what has the words typed: first those whose name starts with
    /// them, then in their name, then elsewhere.
    fn search(&mut self) {
        // Where the kinds have no room, one chosen before could not be seen.
        let group = if self.side().is_some() { self.group } else { 1 };
        let kind = group.checked_sub(2).map(|i| catalogue::KINDS[i].0);
        // Words are looked for in all; so is a list with none of the popular.
        let popular = group == 0 && self.find.text.is_empty() && self.offers.iter().any(|o| POPULAR.contains(&o.id));
        let text = self.find.text.to_lowercase();
        let text = text.trim();
        let mut found: Vec<_> = Vec::new();
        let listed = |o: &&Offer| match kind {
            _ if self.only_mine => self.mine.contains_key(o.id),
            Some(k) => o.kinds.contains(k),
            None => !popular || POPULAR.contains(&o.id),
        };
        for o in self.offers.iter().filter(listed) {
            let (name, id, summary) = (o.name.to_lowercase(), o.id.to_lowercase(), o.summary.to_lowercase());
            if text.split_whitespace().all(|w| [&name, &id, &summary].iter().any(|t| t.contains(w))) {
                let place = POPULAR.iter().position(|p| popular && !self.only_mine && *p == o.id).unwrap_or(0);
                found.push((place, if name.starts_with(text) { 0 } else { 2 - name.contains(text) as i32 }, *o));
            }
        }
        // Installed, but no longer offered, or before the list came.
        for id in self.mine.keys().filter(|id| self.only_mine && id.to_lowercase().contains(text)) {
            if !self.offers.iter().any(|o| o.id == id) {
                let id: &str = id.clone().leak();
                found.push((0, 0, Offer { id, name: id, summary: "", icon: "", text: "", kinds: "" }));
            }
        }
        found.sort_by_key(|f| (f.0, f.1));
        self.rows = found.into_iter().map(|f| f.2).collect();
        self.list.choose(self.list.at, self.rows.len(), self.area());
    }

    /// Shows an application's page.
    fn open(&mut self, offer: Offer<'static>) {
        self.sure = false;
        let entry = repo::entry(&self.summary, &format!("app/{}/x86_64/stable", offer.id));
        let mine = self.mine.get(offer.id);
        let mut size = 0;
        let mut words = Vec::new();
        let mut say = |text: String, colour| words.push((text, colour));
        let mut mark = None;
        let metadata = mine.map(|m| m.metadata.as_str()).or(entry.as_ref().map(|e| e.metadata));
        if let Some(e) = &entry {
            for name in [Some(format!("app/{}/x86_64/stable", offer.id)), repo::runtime_of(e.metadata)].iter().flatten() {
                let now = repo::folder(name).and_then(|f| repo::in_use(self.os.files(), &f));
                if let Some(e) = repo::entry(&self.summary, name).filter(|e| now.is_none_or(|n| n.0 != repo::hex(&e.commit))) {
                    size += e.size;
                }
            }
            match wants::cannot_run(e.metadata) {
                Some(why) if mine.is_none() => say(text!("It would not start here: {}.", why), look::GOLD),
                _ => mark = Some(wants::mark(e.metadata)),
            }
        } else if self.offers.is_empty() {
            say(t!("The list of applications is not here yet.").into(), look::DIM);
        } else {
            say(t!("It is no longer offered.").into(), look::DIM);
        }
        if let Some(metadata) = metadata {
            let given = wants::given(metadata);
            say(if mine.is_some() { t!("It can:") } else { t!("Once installed, it can:") }.into(), look::TEXT);
            if given.is_empty() {
                say(t!("- nothing but show its window and keep its own files").into(), look::DIM);
            }
            given.iter().for_each(|g| say(format!("- {g}"), look::DIM));
            let more = mine.zip(entry.as_ref()).map_or(Vec::new(), |(m, e)| wants::more(&m.metadata, e.metadata));
            if !more.is_empty() {
                say(t!("Its new version also wants to:").into(), look::GOLD);
                more.iter().for_each(|g| say(format!("- {g}"), look::GOLD));
            }
            let missing = wants::missing(metadata);
            if !missing.is_empty() {
                say(text!("It also asks for what arcane does not give: {}.", missing.join(", ")), look::DIM);
            }
            say(String::new(), look::DIM);
        }
        offer.text.split('\r').for_each(|p| say(p.into(), look::TEXT));
        self.page = Some(Page { offer, mark, size, words, lines: Vec::new(), list: List::new(LINE) });
        self.lay_out();
    }

    fn lay_out(&mut self) {
        let columns = ((self.text_area().w - jui::SCROLLBAR - 2 * PAD) / CELL_W).max(8) as usize;
        let Some(p) = &mut self.page else { return };
        p.lines = p.words.iter().flat_map(|(text, colour)| wrap(text, columns).into_iter().map(|text| Line { text, colour: *colour })).collect();
    }

    fn start(&mut self, args: String) {
        // One that gets pictures would be in its way.
        if self.job.is_some() || self.getting.is_some() {
            self.next = Some(args);
            return;
        }
        let refresh = args == "refresh";
        self.note.clear();
        match self.os.start(&format!("job {args}"), !refresh) {
            Some(task) => self.job = Some(Job { task, doing: String::new(), part: 0, refresh }),
            None => self.note = t!("flat could not start").into(),
        }
    }

    /// Does the user have to wait to start something?
    fn busy(&self) -> bool {
        self.next.is_some() || self.job.as_ref().is_some_and(|j| !j.refresh)
    }

    /// Looks at how the job goes.
    fn look(&mut self) -> Next {
        let Some(job) = &mut self.job else { return Next::Same };
        let ended = self.os.ended(job.task);
        let text = String::from_utf8(self.os.files().read(JOB).unwrap_or_default()).unwrap_or_default();
        let mut lines = text.lines();
        let (said, part) = (lines.next().unwrap_or(""), lines.next().and_then(|p| p.parse().ok()).unwrap_or(0).clamp(0, 100));
        let doing = said.strip_prefix("doing ").map(plain);
        if !ended {
            // Until it says something, the file is of the one before.
            let Some(doing) = doing.filter(|d| (d, part) != (&job.doing, job.part)) else { return Next::Same };
            (job.doing, job.part) = (doing, part);
            return Next::Redraw;
        }
        let refresh = job.refresh;
        self.note = match said.strip_prefix("failed ") {
            Some(why) => plain(why),
            None if said == "done" => String::new(),
            None => t!("flat was stopped, or is at work for another program: try again").into(),
        };
        self.job = None;
        if refresh {
            self.read_offers();
        } else {
            self.read_mine();
        }
        if let Some(next) = self.next.take() {
            self.start(next);
        }
        Next::Redraw
    }

    /// Gets the pictures of what is shown.
    fn look_for_icons(&mut self) -> Next {
        if let Some(task) = self.getting {
            if !self.os.ended(task) {
                return Next::Same;
            }
            self.getting = None;
            if let Some(next) = self.next.take() {
                self.start(next);
            }
        }
        let shown = match &self.page {
            Some(p) => alloc::vec![p.offer],
            None => self.list.rows(self.rows.len(), self.area()).map(|(i, _)| self.rows[i]).collect(),
        };
        let mut args = String::from("icons");
        let mut new = Next::Same;
        for o in shown.iter().filter(|o| !o.icon.is_empty() && repo::valid(o.id)) {
            if self.icons.contains_key(o.id) {
                continue;
            }
            let file = self.os.files().read(&format!("{}/{}", catalogue::ICONS, o.id));
            if let Some(px) = file.and_then(|f| menu::scaled(&f, ICON as usize)) {
                self.icons.insert(o.id.into(), px);
                new = Next::Redraw;
            } else if !self.asked.contains(o.id) && args.len() + 1 + o.id.len() <= ARGS {
                args.push(' ');
                args.push_str(o.id);
            }
        }
        // A job looks for another flat when it starts, and must not find
        // this one.
        if args.contains(' ') && self.next.is_none() && self.job.as_ref().is_none_or(|j| !j.doing.is_empty()) {
            self.asked.extend(args.split(' ').skip(1).map(String::from));
            self.getting = self.os.start(&args, false);
        }
        new
    }

    /// Where the list is, or an application's page.
    fn area(&self) -> Rect {
        let top = 2 * PAD + BUTTON_H;
        let left = self.side().map_or(0, |s| s.w + PAD);
        Rect::new(PAD + left, top, self.w - 2 * PAD - left, self.h - top - 2 * PAD - LINE)
    }

    /// The kinds, where the window has room for them.
    fn side(&self) -> Option<Rect> {
        let top = 2 * PAD + BUTTON_H;
        let h = self.h - top - 2 * PAD - LINE;
        (self.w >= SIDE + CELL + 60 && h >= SIDE_ROW * groups().len() as i32).then(|| Rect::new(PAD, top, SIDE, h))
    }

    /// The text of a page, under its name and buttons.
    fn text_area(&self) -> Rect {
        let a = self.area();
        let top = ICON + 2 * PAD;
        Rect::new(a.x, a.y + top, a.w, a.h - top)
    }

    /// Search (or Back), what is installed, Update all.
    fn bar(&self) -> [Rect; 3] {
        let (all, mine) = (Rect::new(self.w - PAD - 136, PAD, 136, BUTTON_H), Rect::new(self.w - 2 * PAD - 272, PAD, 136, BUTTON_H));
        [Rect::new(PAD, PAD, mine.x - 2 * PAD, BUTTON_H), mine, all]
    }

    /// The buttons of the page: what they are, and where.
    fn actions(&self) -> Vec<(Action, Rect)> {
        let Some(p) = &self.page else { return Vec::new() };
        let what: &[Action] = match self.mine.get(p.offer.id) {
            None => &[Action::Install],
            Some(m) if m.newer => &[Action::Remove, Action::Update, Action::Open],
            Some(_) => &[Action::Remove, Action::Open],
        };
        let a = self.area();
        what.iter().enumerate().map(|(i, w)| (*w, Rect::new(a.right() - PAD - 100 - i as i32 * (100 + PAD), a.y + PAD, 100, BUTTON_H))).collect()
    }

    fn can(&self, a: Action) -> bool {
        match a {
            Action::Open => true,
            Action::Remove => !self.busy(),
            Action::Install | Action::Update => !self.busy() && self.page.as_ref().is_some_and(|p| p.mark.is_some()),
        }
    }

    fn act(&mut self, a: Action) -> Next {
        let Some((id, mark)) = self.page.as_ref().filter(|_| self.can(a)).map(|p| (p.offer.id, p.mark.clone())) else { return Next::Same };
        let sure = core::mem::replace(&mut self.sure, false);
        match a {
            Action::Open => {
                // As the menu does, if it is there: the taskbar knows it.
                let how = if menu::owner(self.os.files(), id).is_some() { "open" } else { "run" };
                if self.os.start(&format!("{how} {id}"), true).is_none() {
                    self.note = t!("it could not start").into();
                }
            }
            Action::Install | Action::Update => self.start(format!("install {id} {}", mark.unwrap_or_default())),
            Action::Remove if sure => self.start(format!("remove {id}")),
            Action::Remove => self.sure = true,
        }
        Next::Redraw
    }

    fn updates(&self) -> usize {
        self.mine.values().filter(|m| m.newer).count()
    }

    fn back(&mut self) -> Next {
        if self.page.take().is_none() {
            if self.find.text.is_empty() {
                return Next::Quit;
            }
            self.find = Field::new("");
            self.search();
        }
        Next::Redraw
    }

    /// Lists group `i`.
    fn show(&mut self, i: usize) -> Next {
        (self.group, self.only_mine, self.page) = (i, false, None);
        self.find = Field::new("");
        self.list = List::grid(CELL, ROW);
        self.search();
        Next::Redraw
    }

    fn open_row(&mut self) -> Next {
        match self.rows.get(self.list.at) {
            Some(&o) => {
                self.open(o);
                Next::Redraw
            }
            None => Next::Same,
        }
    }

    fn click(&mut self, x: i32, y: i32) -> Next {
        let [find, mine, all] = self.bar();
        if mine.contains(x, y) {
            self.only_mine = !self.only_mine;
            self.page = None;
            self.list = List::grid(CELL, ROW);
            self.search();
            return Next::Redraw;
        }
        if all.contains(x, y) && self.updates() > 0 && !self.busy() {
            self.start("update".into());
            return Next::Redraw;
        }
        if let Some(s) = self.side().filter(|s| s.contains(x, y)) {
            let i = ((y - s.y) / SIDE_ROW) as usize;
            return if i < groups().len() { self.show(i) } else { Next::Same };
        }
        if self.page.is_some() {
            if find.contains(x, y) {
                return self.back();
            }
            return match self.actions().iter().find(|(_, r)| r.contains(x, y)) {
                Some(&(a, _)) => self.act(a),
                None => Next::Same,
            };
        }
        if find.contains(x, y) {
            self.find.click(x, find);
            return Next::Redraw;
        }
        let area = self.area();
        match self.list.click(x, y, self.os.time_ms(), self.rows.len(), area) {
            Some(_) => self.open_row(),
            None => Next::Same,
        }
    }

    fn icon(&self, c: &mut Canvas, x: i32, y: i32, o: &Offer) {
        let Some(px) = self.icons.get(o.id) else {
            let r = Rect::new(x, y, ICON, ICON);
            match ui::glass() {
                true => c.fill_alpha(r, 0xffffff, 44),
                false => c.fill(r, look::BUTTON),
            }
            let first: String = o.name.chars().take(1).collect();
            c.text(x + ICON / 2 - CELL_W, y + ICON / 2 - CELL_H, &first, look::DIM, 2, false);
            return;
        };
        let seen = Rect::new(x, y, ICON, ICON).intersect(c.clip);
        for py in seen.y..seen.bottom() {
            for px_ in seen.x..seen.right() {
                let at = (py * c.w + px_) as usize;
                c.px[at] = ui::over(px[((py - y) * ICON + px_ - x) as usize], c.px[at]);
            }
        }
    }

    fn draw_side(&self, c: &mut Canvas) {
        let Some(s) = self.side() else { return };
        for (i, name) in groups().into_iter().enumerate() {
            let r = Rect::new(s.x, s.y + i as i32 * SIDE_ROW, s.w, SIDE_ROW);
            let on = i == self.group && !self.only_mine;
            if on {
                c.fill(Rect::new(r.x, r.y + 1, r.w, r.h - 2), if ui::glass() { self.accent } else { look::CHOSEN });
            }
            let ink = match on {
                true if ui::glass() => ui::mac::on(self.accent),
                true => look::BLACK,
                false => look::TEXT,
            };
            ui::words(c, r.x + PAD, r.y + 6, &ui::fit(name, r.w - 2 * PAD), ink);
        }
    }

    fn draw_rows(&self, c: &mut Canvas) {
        let area = self.area();
        ground(c, area);
        let old = c.clip;
        c.set_clip(area);
        for (i, r) in self.list.rows(self.rows.len(), area) {
            if i == self.list.at {
                if ui::glass() {
                    c.fill_alpha(Rect::new(r.x + 4, r.y + 2, r.w - 8, r.h - 4), 0xffffff, 40);
                } else {
                    c.fill(r, look::BUTTON);
                    c.fill(Rect::new(r.x, r.y, 3, r.h), self.accent);
                }
            }
            let o = &self.rows[i];
            self.icon(c, r.x + PAD, r.y + 6, o);
            let x = r.x + 2 * PAD + ICON;
            let state = match self.mine.get(o.id) {
                Some(m) if m.newer => t!("new version"),
                Some(_) => t!("installed"),
                None => "",
            };
            let end = r.right() - PAD - ui::width(state);
            ui::words(c, end, r.y + 10, state, self.accent);
            ui::strong(c, x, r.y + 10, &ui::fit(o.name, end - PAD - x), look::TEXT);
            ui::text(c, x, r.y + 10 + LINE, &ui::fit(o.summary, r.right() - PAD - x), look::DIM);
        }
        c.clip = old;
        if self.rows.is_empty() {
            let why = if self.only_mine && self.mine.is_empty() {
                t!("nothing is installed yet")
            } else if self.offers.is_empty() && self.job.is_some() {
                t!("one moment: the list of applications is on its way")
            } else if self.offers.is_empty() {
                t!("the list of applications is not here yet: it needs the network")
            } else {
                t!("no application has these words")
            };
            ui::words(c, area.x + PAD, area.y + PAD, &ui::fit(why, area.w - 2 * PAD), look::DIM);
        }
        self.list.scrollbar(c, self.rows.len(), area);
        if !ui::glass() {
            c.frame(area, look::DARK_LINE);
        }
    }

    fn draw_page(&self, c: &mut Canvas, p: &Page) {
        let (area, text) = (self.area(), self.text_area());
        ground(c, area);
        self.icon(c, area.x + PAD, area.y + PAD, &p.offer);
        let x = area.x + 2 * PAD + ICON;
        let actions = self.actions();
        let end = actions.last().map_or(area.right(), |a| a.1.x) - PAD;
        ui::strong(c, x, area.y + PAD, &ui::fit(p.offer.name, end - x), look::TEXT);
        ui::text(c, x, area.y + PAD + CELL_H, &ui::fit(p.offer.id, end - x), look::GREY);
        let size = if p.mark.is_none() || p.size == 0 { String::new() } else { text!("{} MB to download", p.size.div_ceil(1_000_000)) };
        ui::words(c, x, area.y + PAD + 2 * CELL_H, &size, look::DIM);
        for (a, r) in actions {
            let label = match a {
                Action::Install => t!("Install"),
                Action::Update => t!("Update"),
                Action::Open => t!("Open"),
                Action::Remove if self.sure => t!("Really?"),
                Action::Remove => t!("Remove"),
            };
            let kind = match a {
                a if !self.can(a) => Button::Off,
                Action::Install | Action::Open => Button::Main,
                _ => Button::Plain,
            };
            button(c, r, label, kind, self.accent);
        }
        for (i, r) in p.list.rows(p.lines.len(), text).filter(|(_, r)| r.bottom() <= text.bottom()) {
            ui::text(c, r.x + PAD, r.y + 2, &p.lines[i].text, p.lines[i].colour);
        }
        p.list.scrollbar(c, p.lines.len(), text);
        if !ui::glass() {
            c.frame(area, look::DARK_LINE);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Install,
    Update,
    Open,
    Remove,
}

impl<O: Os> jui::App for Store<O> {
    fn event(&mut self, e: Event) -> Next {
        let (area, text) = (self.area(), self.text_area());
        match e {
            Event::Close => Next::Quit,
            Event::Key(key::ESCAPE) => self.back(),
            Event::Click { x, y } => self.click(x, y),
            Event::Wheel(n) => {
                match &mut self.page {
                    Some(p) => p.list.wheel(n, p.lines.len(), text),
                    None => self.list.wheel(n, self.rows.len(), area),
                }
                Next::Redraw
            }
            Event::Key(k) => match &mut self.page {
                Some(p) => match k {
                    key::UP | key::DOWN => {
                        p.list.top = p.list.top.saturating_add_signed(if k == key::UP { -1 } else { 1 });
                        p.list.wheel(0, p.lines.len(), text);
                        Next::Redraw
                    }
                    key::BACKSPACE => self.back(),
                    _ => Next::Same,
                },
                None if k == key::ENTER => self.open_row(),
                None if matches!(k, key::UP | key::DOWN | key::PAGE_UP | key::PAGE_DOWN) || self.find.text.is_empty() && matches!(k, key::LEFT | key::RIGHT) => {
                    self.list.key(k, self.rows.len(), area);
                    Next::Redraw
                }
                None if self.find.key(k) => {
                    self.list = List::grid(CELL, ROW);
                    self.search();
                    Next::Redraw
                }
                None => Next::Same,
            },
            _ => Next::Same,
        }
    }

    fn tick(&mut self) -> Next {
        let now = self.os.time_ms();
        if now - self.looked < 200 {
            return Next::Same;
        }
        self.looked = now;
        // The two: a `Redraw` of either is one.
        match (self.look(), self.look_for_icons()) {
            (Next::Same, n) => n,
            (n, _) => n,
        }
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
        self.search();
        self.lay_out();
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.fill(c.bounds(), if ui::glass() { ui::CLEAR } else { look::PANEL });
        let [find, mine, all] = self.bar();
        match &self.page {
            Some(p) => {
                button(c, find, t!("Back"), Button::Plain, self.accent);
                self.draw_page(c, p);
            }
            None => {
                self.find.draw(c, find, true, self.accent);
                if self.find.text.is_empty() {
                    ui::words(c, find.x + 14, find.y + 7, &ui::fit(t!("search for an application"), find.w - 20), look::GREY);
                }
                self.draw_rows(c);
            }
        }
        self.draw_side(c);
        button(c, mine, if self.only_mine { t!("All") } else { t!("Installed") }, Button::Plain, self.accent);
        let kind = if self.updates() == 0 || self.busy() { Button::Off } else { Button::Main };
        button(c, all, t!("Update all"), kind, self.accent);
        let line = Rect::new(PAD, self.h - PAD - LINE, self.w - 2 * PAD, LINE);
        match &self.job {
            Some(j) => {
                c.fill(Rect::new(line.x, line.y, line.w, 2), look::DARK_LINE);
                c.fill(Rect::new(line.x, line.y, line.w * j.part / 100, 2), self.accent);
                let what = if j.doing.is_empty() { t!("starting") } else { &j.doing };
                ui::words(c, line.x, line.y + 5, &ui::fit(&format!("{what}  {}%", j.part), line.w), look::DIM);
            }
            None => {
                let note = if !self.note.is_empty() {
                    self.note.clone()
                } else if self.rows.is_empty() && self.offers.is_empty() {
                    String::new()
                } else {
                    text!("{} application{|s}, {} installed", self.offers.len(), self.mine.len())
                };
                ui::words(c, line.x, line.y + 5, &ui::fit(&note, line.w), look::DIM);
            }
        }
    }
}

/// What the list, or an application's page, is on.
fn ground(c: &mut Canvas, r: Rect) {
    if ui::glass() {
        c.fill_alpha(r, ui::mac::FIELD, 150);
    } else {
        c.fill(r, look::BG);
    }
}

/// What flat says, for people: `app/org.x.Y/x86_64/stable: ...` is
/// `org.x.Y: ...`.
fn plain(said: &str) -> String {
    let words = said.split(' ').map(|w| match w.split('/').collect::<Vec<_>>()[..] {
        ["app" | "runtime", id, "x86_64", branch] => format!("{id}{}", if branch.ends_with(':') { ":" } else { "" }),
        _ => w.into(),
    });
    words.collect::<Vec<_>>().join(" ")
}

/// `text` in lines of `n` characters at most, cut between words.
fn wrap(text: &str, n: usize) -> Vec<String> {
    let mut out = alloc::vec![String::new()];
    let mut wide = 0;
    for word in text.split(' ') {
        let mut long = word.chars().count();
        if wide > 0 && wide + 1 + long > n {
            out.push(String::new());
            wide = 0;
        } else if wide > 0 {
            out.last_mut().unwrap().push(' ');
            wide += 1;
        }
        let mut word = word;
        // One longer than a line: in pieces.
        while long > n {
            let at = word.char_indices().nth(n).map_or(word.len(), |(i, _)| i);
            out.last_mut().unwrap().push_str(&word[..at]);
            out.push(String::new());
            word = &word[at..];
            long -= n;
        }
        out.last_mut().unwrap().push_str(word);
        wide += long;
    }
    out
}

#[cfg_attr(test, allow(dead_code))]
struct Jinxed(flat::Arcane);

impl Os for Jinxed {
    fn files(&mut self) -> &mut dyn Host {
        &mut self.0
    }

    fn start(&mut self, args: &str, own: bool) -> Option<u32> {
        if own { jrt::sys::launch(FLAT, args) } else { jrt::sys::spawn(FLAT, args) }
    }

    fn ended(&mut self, task: u32) -> bool {
        // Waited for, one of its own leaves the list of tasks.
        jrt::sys::has_ended(task) && {
            jrt::sys::wait(task);
            true
        }
    }

    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(args: &str) -> i64 {
    jui::run(t!("applications"), 900, 580, |w, h, accent| Store::new(Jinxed(flat::Arcane::new()), (w, h), accent, args.trim()))
}
