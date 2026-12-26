//! The taskbar's settings, kept in `/arcane/system/taskbar.txt`, and where
//! its parts go on the screen (docs/mockups/taskbar.html): the arcane button,
//! the launchers, the volume, the battery (when there is one), the clock and
//! show desktop, on any edge.
//!
//! ```text
//! taskbar 1
//! edge bottom
//! size 36
//! visibility always
//! launchers left
//! widgets label clock
//! pinned jyu files paint edit browser settings org.gnome.Calculator
//! corners square
//! notifications quiet        (only while it is do not disturb)
//! ```

use crate::appearance::glass;
use crate::desktop::{Item, APPS, MORE, TITLE_MAX};
use crate::gfx::{self, Canvas, Color, Rect};
use crate::launchers;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use lang::tr;

#[cfg(test)]
pub(crate) mod tests;

pub const PATH: &str = "/arcane/system/taskbar.txt";
pub const MIN_SIZE: i32 = 32;
pub const MAX_SIZE: i32 = 64;
pub const DEFAULT_SIZE: i32 = 36;
pub const MAX_PINNED: usize = 12;
/// Room for `MAX_PINNED` launchers with the longest names.
pub const FILE_MAX: usize = 256 + MAX_PINNED * (launchers::ID_MAX + 1);

/// A launcher's length along the taskbar, and the gap between two.
pub const LAUNCHER: i32 = 36;
pub const LAUNCHER_GAP: i32 = 2;
/// Between the arcane button and the first launcher.
pub const FIRST_GAP: i32 = 6;
pub const ARCANE_W: i32 = 88;
pub const ARCANE_W_SHORT: i32 = 44;
/// The arcane button's height on a left or right taskbar.
pub const ARCANE_H_VERTICAL: i32 = 40;
pub const VOLUME_W: i32 = 44;
pub const CLOCK_W: i32 = 104;
pub const CLOCK_H_VERTICAL: i32 = 40;
pub const VOLUME_H_VERTICAL: i32 = 36;
pub const SHOW_DESKTOP: i32 = 10;
/// The bell of the notifications, along the taskbar.
pub const BELL: i32 = 34;
/// The control centre's button beside it.
pub const CONTROL: i32 = 34;
/// The desktops' sign beside that.
pub const DESKS: i32 = 28;
/// What is left of a hidden taskbar: a line on the screen's edge.
pub const HIDDEN: i32 = 2;
pub const EDIT_W: i32 = 600;
pub const EDIT_H: i32 = 2 + EDIT_HEADER + 6 * EDIT_ROW + 8 + EDIT_FOOTER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

pub const EDGES: [(Edge, &str); 4] = [(Edge::Bottom, "bottom"), (Edge::Top, "top"), (Edge::Left, "left"), (Edge::Right, "right")];

impl Edge {
    pub fn vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Always,
    /// Hidden until the pointer touches the edge.
    AutoHide,
    /// Hidden only while a window covers it.
    Dodge,
}

pub const VISIBILITIES: [(Visibility, &str); 3] =
    [(Visibility::Always, "always"), (Visibility::AutoHide, "auto-hide"), (Visibility::Dodge, "dodge")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub edge: Edge,
    /// Height, or width on the left or right.
    pub size: i32,
    pub visibility: Visibility,
    /// Launchers in the middle of the taskbar rather than after the button.
    pub centred: bool,
    /// The widgets: "arcane" on the button, volume, clock, show desktop.
    pub label: bool,
    pub volume: bool,
    pub clock: bool,
    pub show_desktop: bool,
    /// Rounded corners on windows, menus and the taskbar.
    pub rounded: bool,
    /// Do not disturb: only urgent notifications show.
    pub quiet: bool,
    pinned: [Item; MAX_PINNED],
    count: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

/// The name of an app in the file and in the menu, if it is one.
pub fn app_name(item: Item) -> Option<&'static str> {
    match item {
        Item::Listed(l) => launchers::name(l),
        _ => APPS.iter().map(|a| (a.0, a.1)).chain(MORE).find(|a| a.0 == item).map(|a| a.1),
    }
}

/// An app's name in the file: the menu's, but tabi is "browser", as it
/// was before tabi came (files already written keep working).
pub fn file_name(item: Item) -> &'static str {
    match item {
        Item::Browser => "browser",
        Item::Listed(l) => launchers::id(l).unwrap_or(""),
        _ => app_name(item).unwrap_or(""),
    }
}

pub fn app_named(name: &str) -> Option<Item> {
    let own = APPS.iter().map(|a| a.0).chain(MORE.map(|m| m.0));
    own.into_iter().find(|&item| file_name(item) == name || app_name(item) == Some(name)).or_else(|| launchers::find(name).map(Item::Listed))
}

impl Config {
    pub const fn new() -> Config {
        Config {
            edge: Edge::Bottom,
            size: DEFAULT_SIZE,
            visibility: Visibility::Always,
            centred: false,
            label: true,
            volume: false,
            clock: true,
            show_desktop: false,
            rounded: false,
            quiet: false,
            pinned: {
                let mut p = [Item::Jyu; MAX_PINNED];
                (p[1], p[2], p[3], p[4], p[5]) = (Item::Files, Item::Paint, Item::Edit, Item::Browser, Item::Settings);
                p
            },
            count: 6,
        }
    }

    pub fn pinned(&self) -> &[Item] {
        &self.pinned[..self.count]
    }

    pub fn is_pinned(&self, item: Item) -> bool {
        self.pinned().contains(&item)
    }

    /// Adds an app at the end. False if it is not an app or already there.
    pub fn pin(&mut self, item: Item) -> bool {
        if app_name(item).is_none() || self.is_pinned(item) || self.count == MAX_PINNED {
            return false;
        }
        self.pinned[self.count] = item;
        self.count += 1;
        true
    }

    pub fn unpin(&mut self, item: Item) -> bool {
        let Some(i) = self.pinned().iter().position(|&p| p == item) else { return false };
        self.pinned.copy_within(i + 1..self.count, i);
        self.count -= 1;
        true
    }

    /// Moves the launcher at `from` to `to` (both in `pinned`).
    pub fn move_pinned(&mut self, from: usize, to: usize) {
        if from >= self.count || to >= self.count || from == to {
            return;
        }
        let item = self.pinned[from];
        if from < to {
            self.pinned.copy_within(from + 1..=to, from);
        } else {
            self.pinned.copy_within(to..from, to + 1);
        }
        self.pinned[to] = item;
    }

    /// Applies an edit box control (not the slider, `More` or `Done`);
    /// true if something changed.
    pub fn set(&mut self, c: Control) -> bool {
        let before = *self;
        match c {
            Control::Edge(e) => self.edge = e,
            Control::Visibility(v) => self.visibility = v,
            Control::Centred(on) => self.centred = on,
            Control::Rounded(on) => self.rounded = on,
            Control::Label => self.label = !self.label,
            Control::Volume => self.volume = !self.volume,
            Control::Clock => self.clock = !self.clock,
            Control::ShowDesktop => self.show_desktop = !self.show_desktop,
            Control::Size | Control::More | Control::Done => {}
        }
        *self != before
    }

    /// Reads the file: each line it knows changes the default; anything
    /// else is left out.
    pub fn parse(text: &[u8]) -> Config {
        let mut c = Config::new();
        let text = &text[..text.len().min(FILE_MAX)];
        // A file cut in the middle of a character keeps what comes before.
        let text = match core::str::from_utf8(text) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
        };
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some("taskbar 1") {
            return c;
        }
        for line in lines {
            let mut words = line.split_ascii_whitespace();
            let Some(key) = words.next() else { continue };
            match key {
                "edge" => {
                    if let Some(e) = words.next().and_then(|w| EDGES.iter().find(|e| e.1 == w)) {
                        c.edge = e.0;
                    }
                }
                "size" => {
                    if let Some(n) = words.next().and_then(|w| w.parse::<i32>().ok()) {
                        c.size = n.clamp(MIN_SIZE, MAX_SIZE);
                    }
                }
                "visibility" => {
                    if let Some(v) = words.next().and_then(|w| VISIBILITIES.iter().find(|v| v.1 == w)) {
                        c.visibility = v.0;
                    }
                }
                "launchers" => match words.next() {
                    Some("left") => c.centred = false,
                    Some("centre") => c.centred = true,
                    _ => {}
                },
                "widgets" => {
                    c.label = false;
                    c.volume = false;
                    c.clock = false;
                    c.show_desktop = false;
                    for w in words {
                        match w {
                            "label" => c.label = true,
                            "volume" => c.volume = true,
                            "clock" => c.clock = true,
                            "desktop" => c.show_desktop = true,
                            _ => {}
                        }
                    }
                }
                "corners" => match words.next() {
                    Some("square") => c.rounded = false,
                    Some("rounded") => c.rounded = true,
                    _ => {}
                },
                "notifications" => c.quiet = words.next() == Some("quiet"),
                "pinned" => {
                    c.count = 0;
                    for item in words.filter_map(app_named) {
                        c.pin(item);
                    }
                }
                _ => {}
            }
        }
        c
    }

    /// The file's text; returns its length.
    pub fn write(&self, out: &mut [u8; FILE_MAX]) -> usize {
        let mut n = 0;
        let mut put = |s: &str| {
            let b = s.as_bytes();
            let k = b.len().min(FILE_MAX - n);
            out[n..n + k].copy_from_slice(&b[..k]);
            n += k;
        };
        put("taskbar 1\nedge ");
        put(EDGES.iter().find(|e| e.0 == self.edge).map_or("bottom", |e| e.1));
        put("\nsize ");
        let mut digits = [0u8; 2];
        let s = self.size.clamp(MIN_SIZE, MAX_SIZE) as u8;
        digits[0] = b'0' + s / 10;
        digits[1] = b'0' + s % 10;
        put(core::str::from_utf8(&digits).unwrap_or("36"));
        put("\nvisibility ");
        put(VISIBILITIES.iter().find(|v| v.0 == self.visibility).map_or("always", |v| v.1));
        put(if self.centred { "\nlaunchers centre" } else { "\nlaunchers left" });
        put("\nwidgets");
        for (on, name) in [(self.label, " label"), (self.volume, " volume"), (self.clock, " clock"), (self.show_desktop, " desktop")] {
            if on {
                put(name);
            }
        }
        put("\npinned");
        for &item in self.pinned() {
            put(" ");
            put(file_name(item));
        }
        put(if self.rounded { "\ncorners rounded\n" } else { "\ncorners square\n" });
        if self.quiet {
            put("notifications quiet\n");
        }
        n
    }
}

/// Where everything goes, for a configuration, a screen and a number of
/// launchers (pinned apps and windows of apps that are not pinned).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub edge: Edge,
    pub screen: (i32, i32),
    /// The whole taskbar, when it shows.
    pub bar: Rect,
    pub shown: bool,
    pub arcane: Rect,
    pub volume: Option<Rect>,
    /// No one's choice: there when the machine has one.
    pub battery: Option<Rect>,
    pub clock: Option<Rect>,
    pub show_desktop: Option<Rect>,
    pub bell: Rect,
    pub control: Rect,
    /// There as long as a program sees through the camera, and as long as one
    /// hears by the microphone.
    pub signs: [Option<Rect>; 2],
    /// The sign of which desktop is shown.
    pub desks: Rect,
    /// Glass: the bar along the top, with the menu and the widgets (`bar` is
    /// the dock then). Empty in the classic look.
    pub top: Rect,
    /// Where windows go: the screen, less a taskbar that always shows.
    pub work: Rect,
    first: i32,
    /// Launchers stop before this (the first widget).
    end: i32,
    /// A launcher's length along the taskbar.
    side: i32,
}

/// Glass: the top bar, and the dock's room round its icons, between two of
/// them, and to the screen's edge.
pub const TOP_H: i32 = 28;
pub const DOCK_PAD: i32 = 11;
pub const DOCK_GAP: i32 = 10;
pub const DOCK_EDGE: i32 = 8;
pub const TOP_CLOCK_W: i32 = 17 * 8 + 20;
/// How much an icon grows under the pointer.
pub const GROW: i32 = 10;
/// The name over an icon: its height, and the room for the longest.
pub const TIP_H: i32 = 26;

/// Whether the camera is on, and the microphone.
static RECORDS: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];

/// Does the taskbar say that the camera is on, and the microphone?
pub fn records() -> [bool; 2] {
    [0, 1].map(|i| RECORDS[i].load(Relaxed))
}

/// True if that is news.
pub fn say_records(on: [bool; 2]) -> bool {
    [0, 1].map(|i| RECORDS[i].swap(on[i], Relaxed)) != on
}

/// The signs for them, a camera and a microphone, in the red of what records.
pub fn draw_signs(c: &mut Canvas, signs: &[Option<Rect>; 2]) {
    const RED: Color = 0xff4d4d;
    if let Some(r) = signs[1] {
        let (x, y) = (r.x + (r.w - 11) / 2, r.y + (r.h - 14) / 2);
        c.round(Rect::new(x + 3, y, 5, 9), 2, RED, 255);
        c.fill(Rect::new(x, y + 5, 1, 4), RED);
        c.fill(Rect::new(x + 10, y + 5, 1, 4), RED);
        c.fill(Rect::new(x + 1, y + 9, 1, 1), RED);
        c.fill(Rect::new(x + 9, y + 9, 1, 1), RED);
        c.fill(Rect::new(x + 2, y + 10, 7, 1), RED);
        c.fill(Rect::new(x + 5, y + 11, 1, 2), RED);
        c.fill(Rect::new(x + 3, y + 13, 5, 1), RED);
    }
    let Some(r) = signs[0] else { return };
    let (x, y) = (r.x + (r.w - 17) / 2, r.y + (r.h - 10) / 2);
    c.round(Rect::new(x, y, 12, 10), 2, RED, 255);
    for i in 0..4 {
        c.fill(Rect::new(x + 13 + i, y + 4 - i, 1, 2 + 2 * i), RED);
    }
}

fn dock(c: &Config, w: i32, h: i32, shown: bool, launchers: usize) -> Layout {
    let n = launchers.max(1) as i32;
    let long = if c.edge.vertical() { h - TOP_H } else { w };
    let side = (c.size.clamp(MIN_SIZE, MAX_SIZE) + 12).min((long - 2 * DOCK_EDGE - 2 * DOCK_PAD) / n - DOCK_GAP).max(16);
    let (len, deep) = (n * (side + DOCK_GAP) - DOCK_GAP + 2 * DOCK_PAD, side + 2 * DOCK_PAD);
    let bar = match c.edge {
        Edge::Bottom => Rect::new((w - len) / 2, h - DOCK_EDGE - deep, len, deep),
        Edge::Top => Rect::new((w - len) / 2, TOP_H + DOCK_EDGE, len, deep),
        Edge::Left => Rect::new(DOCK_EDGE, TOP_H + (h - TOP_H - len) / 2, deep, len),
        Edge::Right => Rect::new(w - DOCK_EDGE - deep, TOP_H + (h - TOP_H - len) / 2, deep, len),
    };
    let mut x = w - 6;
    let mut take = |on: bool, len: i32| {
        on.then(|| {
            x -= len;
            Rect::new(x, 0, len, TOP_H)
        })
    };
    let show_desktop = take(c.show_desktop, 2 * SHOW_DESKTOP);
    let clock = take(c.clock, TOP_CLOCK_W);
    let battery = take(crate::battery::shown().is_some(), crate::battery::WIDGET_W);
    let volume = take(c.volume, VOLUME_W);
    let bell = take(true, BELL).unwrap_or(Rect::EMPTY);
    let control = take(true, CONTROL).unwrap_or(Rect::EMPTY);
    let signs = records().map(|on| take(on, CONTROL));
    let desks = take(true, DESKS).unwrap_or(Rect::EMPTY);
    let shown = shown || c.visibility == Visibility::Always;
    let taken = if c.visibility == Visibility::Always { deep + 2 * DOCK_EDGE } else { 0 };
    let work = match c.edge {
        Edge::Bottom => Rect::new(0, TOP_H, w, h - TOP_H - taken),
        Edge::Top => Rect::new(0, TOP_H + taken, w, h - TOP_H - taken),
        Edge::Left => Rect::new(taken, TOP_H, w - taken, h - TOP_H),
        Edge::Right => Rect::new(0, TOP_H, w - taken, h - TOP_H),
    };
    let first = if c.edge.vertical() { bar.y } else { bar.x } + DOCK_PAD;
    Layout {
        edge: c.edge,
        screen: (w, h),
        bar,
        shown,
        arcane: Rect::new(6, 0, if c.label { ARCANE_W } else { ARCANE_W_SHORT }, TOP_H),
        volume,
        battery,
        clock,
        show_desktop,
        bell,
        control,
        signs,
        desks,
        top: Rect::new(0, 0, w, TOP_H),
        work,
        first,
        end: 0,
        side,
    }
}

pub fn layout(c: &Config, w: i32, h: i32, shown: bool, launchers: usize) -> Layout {
    if glass() {
        return dock(c, w, h, shown, launchers);
    }
    let s = c.size.clamp(MIN_SIZE, MAX_SIZE);
    let bar = match c.edge {
        Edge::Bottom => Rect::new(0, h - s, w, s),
        Edge::Top => Rect::new(0, 0, w, s),
        Edge::Left => Rect::new(0, 0, s, h),
        Edge::Right => Rect::new(w - s, 0, s, h),
    };
    let mut l = Layout {
        edge: c.edge,
        screen: (w, h),
        bar,
        // Hidden, it could not say so.
        shown: shown || c.visibility == Visibility::Always || records() != [false; 2],
        arcane: Rect::EMPTY,
        volume: None,
        battery: None,
        clock: None,
        show_desktop: None,
        top: Rect::EMPTY,
        bell: Rect::EMPTY,
        control: Rect::EMPTY,
        signs: [None; 2],
        desks: Rect::EMPTY,
        work: Rect::new(0, 0, w, h),
        first: 0,
        end: 0,
        side: LAUNCHER,
    };
    let battery = crate::battery::shown().is_some();
    let inner = l.inner();
    let n = launchers as i32;
    let row = (n * (LAUNCHER + LAUNCHER_GAP) - LAUNCHER_GAP).max(0);
    if c.edge.vertical() {
        l.arcane = Rect::new(inner.x, 0, inner.w, ARCANE_H_VERTICAL);
        let mut y = h;
        let mut take = |on: bool, len: i32| {
            on.then(|| {
                y -= len;
                Rect::new(inner.x, y, inner.w, len)
            })
        };
        l.show_desktop = take(c.show_desktop, SHOW_DESKTOP);
        l.clock = take(c.clock, CLOCK_H_VERTICAL);
        l.battery = take(battery, crate::battery::WIDGET_H_VERTICAL);
        l.volume = take(c.volume, VOLUME_H_VERTICAL);
        l.bell = take(true, BELL).unwrap_or(Rect::EMPTY);
        l.control = take(true, CONTROL).unwrap_or(Rect::EMPTY);
        l.signs = records().map(|on| take(on, CONTROL));
        l.desks = take(true, DESKS).unwrap_or(Rect::EMPTY);
        l.end = y;
        l.first = l.arcane.bottom() + FIRST_GAP;
        if c.centred {
            l.first = l.first.max((h - row) / 2);
        }
    } else {
        l.arcane = Rect::new(0, inner.y, if c.label { ARCANE_W } else { ARCANE_W_SHORT }, inner.h);
        let mut x = w;
        let mut take = |on: bool, len: i32| {
            on.then(|| {
                x -= len;
                Rect::new(x, inner.y, len, inner.h)
            })
        };
        l.show_desktop = take(c.show_desktop, SHOW_DESKTOP);
        l.clock = take(c.clock, CLOCK_W);
        l.battery = take(battery, crate::battery::WIDGET_W);
        l.volume = take(c.volume, VOLUME_W);
        l.bell = take(true, BELL).unwrap_or(Rect::EMPTY);
        l.control = take(true, CONTROL).unwrap_or(Rect::EMPTY);
        l.signs = records().map(|on| take(on, CONTROL));
        l.desks = take(true, DESKS).unwrap_or(Rect::EMPTY);
        l.end = x;
        l.first = l.arcane.right() + FIRST_GAP;
        if c.centred {
            l.first = l.first.max((w - row) / 2);
        }
    }
    if c.visibility == Visibility::Always {
        l.work = match c.edge {
            Edge::Bottom => Rect::new(0, 0, w, h - s),
            Edge::Top => Rect::new(0, s, w, h - s),
            Edge::Left => Rect::new(s, 0, w - s, h),
            Edge::Right => Rect::new(0, 0, w - s, h),
        };
    }
    l
}

impl Layout {
    pub fn vertical(&self) -> bool {
        self.edge.vertical()
    }

    /// Is the pointer at `x, y` on the taskbar (or the top bar)?
    pub fn takes(&self, x: i32, y: i32) -> bool {
        self.top.contains(x, y) || self.shown && self.bar.contains(x, y)
    }

    /// Glass: where the name `letters` long goes, by launcher `i`.
    pub fn tip(&self, i: usize, letters: usize) -> Rect {
        let l = self.launcher(i);
        let w = letters as i32 * 8 + 24;
        self.beside(Rect::new(l.x + (l.w - w) / 2, l.y + (l.h - TIP_H) / 2, 0, 0), w, TIP_H)
    }

    /// What changes when the pointer comes to launcher `i` or leaves it.
    pub fn hover_area(&self, i: usize) -> Rect {
        let l = self.launcher(i);
        if self.top.is_empty() {
            return l;
        }
        l.inset(-GROW).union(self.tip(i, TITLE_MAX))
    }

    /// The 1-pixel line on the side of the screen's middle.
    pub fn line(&self) -> Rect {
        let b = self.bar;
        match self.edge {
            Edge::Bottom => Rect::new(b.x, b.y, b.w, 1),
            Edge::Top => Rect::new(b.x, b.bottom() - 1, b.w, 1),
            Edge::Left => Rect::new(b.right() - 1, b.y, 1, b.h),
            Edge::Right => Rect::new(b.x, b.y, 1, b.h),
        }
    }

    /// The taskbar less its line.
    pub fn inner(&self) -> Rect {
        let b = self.bar;
        match self.edge {
            Edge::Bottom => Rect::new(b.x, b.y + 1, b.w, b.h - 1),
            Edge::Top => Rect::new(b.x, b.y, b.w, b.h - 1),
            Edge::Left => Rect::new(b.x, b.y, b.w - 1, b.h),
            Edge::Right => Rect::new(b.x + 1, b.y, b.w - 1, b.h),
        }
    }

    /// What is left on the edge of a hidden taskbar.
    pub fn hidden_line(&self) -> Rect {
        let (w, h) = self.screen;
        match self.edge {
            Edge::Bottom => Rect::new(0, h - HIDDEN, w, HIDDEN),
            Edge::Top => Rect::new(0, 0, w, HIDDEN),
            Edge::Left => Rect::new(0, 0, HIDDEN, h),
            Edge::Right => Rect::new(w - HIDDEN, 0, HIDDEN, h),
        }
    }

    /// What the taskbar covers now.
    pub fn visible(&self) -> Rect {
        if self.shown {
            self.bar
        } else {
            self.hidden_line()
        }
    }

    /// Launcher `i`; empty when it does not fit before the widgets.
    pub fn launcher(&self, i: usize) -> Rect {
        if !self.top.is_empty() {
            let at = self.first + i as i32 * (self.side + DOCK_GAP);
            let (x, y) = if self.vertical() { (self.bar.x + DOCK_PAD, at) } else { (at, self.bar.y + DOCK_PAD) };
            return Rect::new(x, y, self.side, self.side);
        }
        let at = self.first + i as i32 * (LAUNCHER + LAUNCHER_GAP);
        if at + LAUNCHER > self.end - 4 {
            return Rect::EMPTY;
        }
        let inner = self.inner();
        if self.vertical() {
            Rect::new(inner.x, at, inner.w, LAUNCHER)
        } else {
            Rect::new(at, inner.y, LAUNCHER, inner.h)
        }
    }

    /// The running mark of a launcher: `long` for the window with the keys.
    pub fn mark(&self, launcher: Rect, long: bool) -> Rect {
        if !self.top.is_empty() {
            let (cx, cy) = (launcher.x + launcher.w / 2, launcher.y + launcher.h / 2);
            let len = if long { 12 } else { 4 };
            return match self.edge {
                Edge::Bottom | Edge::Top => Rect::new(cx - len / 2, launcher.bottom() + 3, len, 4),
                Edge::Left => Rect::new(launcher.x - 7, cy - len / 2, 4, len),
                Edge::Right => Rect::new(launcher.right() + 3, cy - len / 2, 4, len),
            };
        }
        let len = if long { 20 } else { 12 };
        let (w, h) = self.screen;
        match self.edge {
            Edge::Bottom => Rect::new(launcher.x + (launcher.w - len) / 2, h - 4, len, 2),
            Edge::Top => Rect::new(launcher.x + (launcher.w - len) / 2, 2, len, 2),
            Edge::Left => Rect::new(2, launcher.y + (launcher.h - len) / 2, 2, len),
            Edge::Right => Rect::new(w - 4, launcher.y + (launcher.h - len) / 2, 2, len),
        }
    }

    /// A box of `w` x `h` opening from the taskbar at `anchor` (a launcher,
    /// a button, or the pointer), kept on the screen.
    pub fn beside(&self, anchor: Rect, w: i32, h: i32) -> Rect {
        let (sw, sh) = self.screen;
        if !self.top.is_empty() {
            let b = self.bar.inset(-DOCK_EDGE);
            let (x, y) = match self.edge {
                _ if anchor.y < self.top.bottom() => (anchor.x.max(DOCK_EDGE), self.top.bottom() + 6),
                Edge::Bottom => (anchor.x, b.y - h),
                Edge::Top => (anchor.x, b.bottom()),
                Edge::Left => (b.right(), anchor.y),
                Edge::Right => (b.x - w, anchor.y),
            };
            return Rect::new(x.clamp(0, (sw - w).max(0)), y.clamp(0, (sh - h).max(0)), w, h);
        }
        let b = self.bar;
        let (x, y) = match self.edge {
            Edge::Bottom => (anchor.x, b.y - h),
            Edge::Top => (anchor.x, b.bottom()),
            Edge::Left => (b.right(), anchor.y),
            Edge::Right => (b.x - w, anchor.y),
        };
        Rect::new(x.clamp(0, (sw - w).max(0)), y.clamp(0, (sh - h).max(0)), w, h)
    }

    /// The arcane menu (`w` x `h`), from the button.
    pub fn menu(&self, w: i32, h: i32) -> Rect {
        self.beside(Rect::new(0, 0, 0, 0), w, h)
    }

    /// The edit box, in the middle of the screen's side of the taskbar.
    pub fn edit_box(&self) -> Rect {
        let (sw, sh) = self.screen;
        if !self.top.is_empty() {
            let mid = Rect::new((sw - EDIT_W) / 2, (sh - EDIT_H) / 2, EDIT_W, EDIT_H);
            return if self.vertical() { mid } else { self.beside(Rect::new(mid.x, sh, 0, 0), EDIT_W, EDIT_H) };
        }
        let b = self.bar;
        let (x, y) = match self.edge {
            Edge::Bottom => ((sw - EDIT_W) / 2, b.y - EDIT_H),
            Edge::Top => ((sw - EDIT_W) / 2, b.bottom()),
            Edge::Left => (b.right() + (sw - b.w - EDIT_W) / 2, (sh - EDIT_H) / 2),
            Edge::Right => ((sw - b.w - EDIT_W) / 2, (sh - EDIT_H) / 2),
        };
        Rect::new(x.max(0), y.max(0), EDIT_W, EDIT_H)
    }
}

/// The controls of the edit box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Edge(Edge),
    /// The height slider.
    Size,
    Visibility(Visibility),
    Centred(bool),
    Rounded(bool),
    Label,
    Volume,
    Clock,
    ShowDesktop,
    More,
    Done,
}

pub const EDIT_HEADER: i32 = 40;
pub const EDIT_ROW: i32 = 36;
pub const EDIT_FOOTER: i32 = 48;
/// Where the controls start, right of the row names.
pub const EDIT_CONTROLS: i32 = 120;
pub const WIDGETS: [(Control, &str); 4] =
    [(Control::Label, "\"arcane\" label"), (Control::Volume, "volume"), (Control::Clock, "clock"), (Control::ShowDesktop, "show desktop")];
pub const VISIBILITY_NAMES: [&str; 3] = ["always visible", "auto-hide", "dodge windows"];

/// The edit box at `r`.
#[derive(Clone, Copy)]
pub struct EditBox(pub Rect);

impl EditBox {
    /// Row `i` (position, height, visibility, launchers, widgets, corners).
    pub fn row(&self, i: i32) -> Rect {
        let r = self.0;
        Rect::new(r.x, r.y + 2 + EDIT_HEADER + i * EDIT_ROW, r.w, EDIT_ROW)
    }

    pub fn edge(&self, i: usize) -> Rect {
        let r = self.row(0);
        Rect::new(r.x + EDIT_CONTROLS + i as i32 * 76, r.y + 6, 76, 24)
    }

    /// The slider's track.
    pub fn track(&self) -> Rect {
        let r = self.row(1);
        Rect::new(r.x + EDIT_CONTROLS + 32, r.y + 11, 216, 14)
    }

    /// One of a row of check boxes or radio buttons with these labels, as
    /// wide as its label.
    fn item(&self, row: i32, labels: &[&str], i: usize) -> Rect {
        let r = self.row(row);
        let mut x = r.x + EDIT_CONTROLS;
        for l in &labels[..i] {
            x += 22 + gfx::width(tr(l)) + 18;
        }
        Rect::new(x, r.y + 8, 22 + gfx::width(tr(labels[i])), 20)
    }

    pub fn visibility(&self, i: usize) -> Rect {
        self.item(2, &VISIBILITY_NAMES, i)
    }

    pub fn align(&self, i: usize) -> Rect {
        let r = self.row(3);
        Rect::new(r.x + EDIT_CONTROLS + i as i32 * 76, r.y + 6, 76, 24)
    }

    pub fn corners(&self, i: usize) -> Rect {
        let r = self.row(5);
        Rect::new(r.x + EDIT_CONTROLS + i as i32 * 76, r.y + 6, 76, 24)
    }

    pub fn widget(&self, i: usize) -> Rect {
        let names = WIDGETS.map(|w| w.1);
        self.item(4, &names, i)
    }

    pub fn done(&self) -> Rect {
        let r = self.0;
        Rect::new(r.right() - 16 - 52, r.bottom() - EDIT_FOOTER + 10, 52, 28)
    }

    pub fn more(&self) -> Rect {
        let d = self.done();
        Rect::new(d.x - 8 - 140, d.y, 140, 28)
    }

    pub fn control_at(&self, x: i32, y: i32) -> Option<Control> {
        let hit = |r: Rect| r.contains(x, y);
        if let Some(i) = (0..4).find(|&i| hit(self.edge(i))) {
            return Some(Control::Edge(EDGES[i].0));
        }
        if hit(self.track().inset(-6)) {
            return Some(Control::Size);
        }
        if let Some(i) = (0..3).find(|&i| hit(self.visibility(i))) {
            return Some(Control::Visibility(VISIBILITIES[i].0));
        }
        if let Some(i) = (0..2).find(|&i| hit(self.align(i))) {
            return Some(Control::Centred(i == 1));
        }
        if let Some(i) = (0..2).find(|&i| hit(self.corners(i))) {
            return Some(Control::Rounded(i == 1));
        }
        if let Some(i) = (0..4).find(|&i| hit(self.widget(i))) {
            return Some(WIDGETS[i].0);
        }
        if hit(self.done()) {
            return Some(Control::Done);
        }
        hit(self.more()).then_some(Control::More)
    }

    /// The size the slider gives at `x`.
    pub fn size_at(&self, x: i32) -> i32 {
        let t = self.track();
        let k = (x - t.x).clamp(0, t.w);
        MIN_SIZE + (k * (MAX_SIZE - MIN_SIZE) + t.w / 2) / t.w
    }
}
