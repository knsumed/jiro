//! The desktop: windows, which is on top, the arcane menu and the taskbar
//! (its launchers, right-click menus and edit mode), and what a pointer
//! move or click does to them (the desktop itself has no icons). The look
//! is docs/mockups/desktop.html and taskbar.html; drawing is in `draw`.
//!
//! Pure bookkeeping: the caller feeds pointer and time, takes the damaged
//! rectangle and redraws it, and acts on the returned `Action`.

pub mod dither;
pub mod draw;
pub mod event;

use crate::appearance::glass;
use crate::gfx::{self, Rect, Region};
use crate::keyboard::Key;
use crate::launchers;
use crate::taskbar::{self, Config, Control, EditBox, Layout, Visibility};
use lang::{t, tr};

/// The screen size jinxed starts with (QEMU's adapter), and the limits.
pub const W: i32 = 1280;
pub const H: i32 = 800;
pub const MIN_W: u32 = 800;
pub const MIN_H: u32 = 600;
pub const MAX_W: u32 = 3840;
pub const MAX_H: u32 = 2400;

#[cfg(not(test))]
static SIZE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new((W as u64) << 32 | H as u64);

#[cfg(test)]
std::thread_local! {
    static SIZE: core::cell::Cell<(i32, i32)> = const { core::cell::Cell::new((W, H)) };
}

/// The screen's width and height.
pub fn size() -> (i32, i32) {
    #[cfg(not(test))]
    {
        let v = SIZE.load(core::sync::atomic::Ordering::Relaxed);
        ((v >> 32) as i32, v as u32 as i32)
    }
    #[cfg(test)]
    SIZE.with(|s| s.get())
}

pub fn w() -> i32 {
    size().0
}

pub fn h() -> i32 {
    size().1
}

/// At boot, before the desktop is made; later, `Desktop::screen_changed`
/// follows.
pub fn set_size(w: i32, h: i32) {
    #[cfg(not(test))]
    SIZE.store((w as u64) << 32 | h as u32 as u64, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    SIZE.with(|s| s.set((w, h)));
}

/// The part of a `w` x `h` screen the desktop uses: all of it up to
/// `MAX_W` x `MAX_H` (then the top left); `None` under `MIN_W` x `MIN_H`.
pub fn fit(w: u32, h: u32) -> Option<(i32, i32)> {
    if w < MIN_W || h < MIN_H {
        return None;
    }
    Some((w.min(MAX_W) as i32, h.min(MAX_H) as i32))
}

/// The same where the screen is `stride` pixels a line and jinxed may see
/// `front` bytes of it, and has `back` bytes to draw it in: the best that
/// fits.
pub fn fit_in(w: u32, h: u32, stride: u32, front: u64, back: u64) -> Option<(i32, i32)> {
    let lines = front / (stride.max(1) as u64 * 4);
    let (w, h) = fit(w, h.min(lines.min(MAX_H as u64) as u32))?;
    [(w, h), (w.min(1920), h.min(1080)), (w.min(1280), h.min(800)), (w.min(MIN_W as i32), h.min(MIN_H as i32))]
        .into_iter()
        .find(|&(w, h)| w as u64 * h as u64 * 4 <= back)
}

/// The taskbar's height when nothing else is chosen.
pub const TASKBAR_H: i32 = taskbar::DEFAULT_SIZE;
/// (Their launchers and the pinned ones still fit a dock on 800x600.)
pub const MAX_WINDOWS: usize = 14;
/// How many desktops the windows are on.
pub const DESKS: u8 = 4;
pub const TITLE_MAX: usize = 24;
/// Title bar height, inside the 1-pixel border, and its bottom line.
pub const TITLE_H: i32 = 24;
/// The same on glass.
pub const GLASS_TITLE_H: i32 = 32;

pub fn title_h() -> i32 {
    if glass() { GLASS_TITLE_H } else { TITLE_H }
}

/// How far a box's shadow goes on glass; `classic` in the classic look.
fn halo(classic: i32) -> i32 {
    if glass() { crate::glass::SHADOW + 6 } else { classic }
}
pub const BUTTON: i32 = 16;
/// How much of a title bar always stays on screen.
pub const KEEP_VISIBLE: i32 = 24;

pub const MENU_W: i32 = 400;

/// Programs' windows: their content is at least this, at most this (and
/// never more than fits above the taskbar).
pub const APP_MIN_W: i32 = 120;
pub const APP_MIN_H: i32 = 16;
pub const APP_MAX_W: i32 = 1200;
pub const APP_MAX_H: i32 = 720;

/// Which programs that jsh waits for (`run`) may still bring a window in
/// front long after they started (Wine's windows come late): once each,
/// and only while jyu, the terminal that waits for them, has the focus.
/// So a running program cannot take the keys from another window, nor keep
/// taking them back from jyu (where Ctrl+C stops it).
#[derive(Clone, Copy, Debug, Default)]
pub struct LateFront {
    used: [u32; 8],
    next: usize,
    /// What the user started from the desktop last (0: none), if they did
    /// nothing else since: they wait for it, however long it takes.
    launched: u32,
}

impl LateFront {
    pub fn launched(&mut self, group: u32) {
        self.launched = group;
    }

    /// The user typed or clicked: a window must not take what comes next.
    pub fn busy(&mut self) {
        self.launched = 0;
    }

    /// May a window of `group` come in front, as what the user started last?
    pub fn awaited(&mut self, group: u32) -> bool {
        let yes = group != 0 && group == self.launched;
        if yes {
            self.launched = 0;
        }
        yes
    }

    /// May a window of the foreground program `group` come in front now
    /// (`jyu_focused`: jyu's window has the focus)? Counts the turn.
    pub fn allow(&mut self, group: u32, jyu_focused: bool) -> bool {
        if !jyu_focused || group == 0 || self.used.contains(&group) {
            return false;
        }
        self.used[self.next] = group;
        self.next = (self.next + 1) % self.used.len();
        true
    }
}

/// Which window has the keys, and since when. A program kept apart can put a
/// window over another, or take one away, just before the user presses Enter
/// or the button: for a moment, that is not for the window which comes up.
#[derive(Clone, Copy, Debug, Default)]
pub struct Front {
    win: Option<u32>,
    /// A program kept apart is behind it (it, or one of its group), or it is
    /// a question a program asked.
    apart: bool,
    since: u64,
    wary: bool,
}

/// How long that is.
const SOON_MS: u64 = 700;

impl Front {
    pub fn has(&self, win: Option<u32>) -> bool {
        self.win == win
    }

    /// `win` has the keys at `now`.
    pub fn is(&mut self, win: Option<u32>, apart: bool, now: u64) {
        if !self.has(win) {
            *self = Front { win, apart, since: now, wary: apart || self.apart };
        }
    }

    /// Is what the user does not yet for this window?
    pub fn too_soon(&self, now: u64) -> bool {
        self.wary && now - self.since < SOON_MS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Jyu,
    Task(u32),
}

/// What a window's taskbar button shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Jyu,
    Paint,
    App,
    /// The settings window, drawn by jinxed.
    Settings,
    /// tabi, the web browser.
    Browser,
    Files,
    Edit,
    /// The window that finds and installs applications.
    Store,
    Music,
    Monitor,
    Calc,
    Camera,
    /// The pictures' window, and the one where a file is chosen: they are
    /// in no menu, but have icons.
    View,
    Choose,
    /// What Super+Space opens: not on the taskbar.
    Find,
    /// Of a program started from this launcher (`launchers`).
    Listed(u8),
}

#[derive(Clone, Copy)]
pub struct Title {
    bytes: [u8; TITLE_MAX],
    len: usize,
}

impl Title {
    /// The first `TITLE_MAX` bytes of `s`, cut at a character boundary.
    pub fn new(s: &str) -> Title {
        let mut len = s.len().min(TITLE_MAX);
        while !s.is_char_boundary(len) {
            len -= 1;
        }
        let mut bytes = [0; TITLE_MAX];
        bytes[..len].copy_from_slice(&s.as_bytes()[..len]);
        Title { bytes, len }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }
}

#[derive(Clone, Copy)]
pub struct Window {
    pub id: u32,
    pub owner: Owner,
    pub kind: Kind,
    pub title: Title,
    /// Border included.
    pub frame: Rect,
    pub minimized: bool,
    /// Which desktop it is on (from 0), and whether that is not the one shown.
    pub desk: u8,
    away: bool,
    /// All of it is glass: its owner draws only what is on the glass.
    pub clear: bool,
    /// Its owner can draw it at another size: it may fill the screen.
    pub sizable: bool,
    /// It fills the screen or a part of it: its frame before, and which part.
    before: Option<Rect>,
    part: Part,
    /// The frame its owner was asked to fill, and the part of the screen
    /// that is, if it is one.
    asked: Option<(Rect, Option<Part>)>,
    /// Another number for each change of what is drawn in it.
    look: u32,
}

/// All that a window's glass is drawn from: what was drawn from the same is
/// the same.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Behind {
    pub id: u32,
    pub frame: Rect,
    /// It has the keys: its rim is lit.
    lit: bool,
    /// What the windows are over (`Desktop::ground`), and those under it, the
    /// lowest first: which, how it looks, and where.
    ground: u32,
    windows: [(u32, u32, Rect); MAX_WINDOWS],
}

/// A part of the screen for a window: -1, the left (or upper) half; 0, all;
/// 1, the right (or lower) half.
pub type Part = (i8, i8);

/// A window dragged to within this of an edge takes a part of the screen.
const SNAP: i32 = 8;

/// Two clicks on a title bar within this many ms fill the screen.
const DOUBLE_MS: u64 = 500;

/// What a frame leaves inside.
fn inside(frame: Rect) -> (i32, i32) {
    (frame.w - 2, frame.h - title_h() - 3)
}

impl Window {
    /// Is it on the screen (perhaps under others)?
    pub fn shows(&self) -> bool {
        !self.minimized && !self.away
    }

    /// Where the owner draws.
    pub fn content(&self) -> Rect {
        let f = self.frame;
        Rect::new(f.x + 1, f.y + title_h() + 2, f.w - 2, f.h - title_h() - 3)
    }

    pub fn title_bar(&self) -> Rect {
        Rect::new(self.frame.x + 1, self.frame.y + 1, self.frame.w - 2, title_h())
    }

    /// Where the title text may go: after the dot, before the buttons.
    pub fn title_text(&self) -> Rect {
        let t = self.title_bar();
        if glass() {
            let from = self.buttons()[1].right() + 8;
            return Rect::new(from, t.y, (t.right() - 16 - from).max(0), t.h);
        }
        let end = self.buttons()[0].x - 6;
        Rect::new(t.x + 22, t.y, (end - t.x - 22).max(0), TITLE_H)
    }

    /// Minimize, maximize, close: left to right at the right end, or, on
    /// glass, close first at the left end.
    pub fn buttons(&self) -> [Rect; 3] {
        if glass() {
            let f = self.frame;
            let at = |i: i32| Rect::new(f.x + 13 + i * 20, f.y + 1 + (GLASS_TITLE_H - BUTTON) / 2, BUTTON, BUTTON);
            return [at(1), at(2), at(0)];
        }
        let close = Rect::new(self.frame.right() - 1 - 4 - BUTTON, self.frame.y + 1 + 4, BUTTON, BUTTON);
        let max = close.offset(-(BUTTON + 3), 0);
        let min = max.offset(-(BUTTON + 3), 0);
        [min, max, close]
    }

    /// The window with its shadow.
    pub fn area(&self) -> Rect {
        let f = self.frame;
        if glass() {
            return f.inset(-halo(6));
        }
        Rect::new(f.x, f.y, f.w + 6, f.h + 6)
    }

    /// What of it is glass: all of a clear window, the title bar of others.
    pub fn pane(&self) -> Rect {
        let f = self.frame;
        if self.clear { f } else { Rect::new(f.x, f.y, f.w, title_h() + 2) }
    }
}

/// Things the menu and the desktop icons open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Files,
    Jyu,
    Paint,
    Edit,
    Browser,
    Settings,
    Home,
    System,
    Store,
    Music,
    Monitor,
    Calc,
    Camera,
    /// A program listed in the menu besides these (`launchers`).
    Listed(u8),
}

pub const APPS: [(Item, &str, &str); 6] = [
    (Item::Files, "files", "your files"),
    (Item::Jyu, "jyu", "jsh sessions"),
    (Item::Paint, "paint", "draw"),
    (Item::Edit, "edit", "text editor"),
    (Item::Browser, "tabi", "web browser"),
    (Item::Settings, "settings", "system settings"),
];
/// The first ones beside them, in the column of what is installed.
pub const MORE: [(Item, &str); 5] = [(Item::Store, "store"), (Item::Music, "music"), (Item::Monitor, "monitor"), (Item::Calc, "calc"), (Item::Camera, "camera")];
pub const PLACES: [(Item, &str); 2] = [(Item::Home, "home"), (Item::System, "system")];

/// The menu's parts, top to bottom.
pub const MENU_HEADER_H: i32 = 64;
pub const APP_ROW_H: i32 = 32;
pub const PLACE_ROW_H: i32 = 30;
pub const LABEL_H: i32 = 22;
pub const MENU_FOOTER_H: i32 = 52;
const APPS_H: i32 = 10 + LABEL_H + APPS.len() as i32 * APP_ROW_H + 6;
const PLACES_H: i32 = 1 + 8 + LABEL_H + PLACES.len() as i32 * PLACE_ROW_H + 8;
/// Beside them, columns of what is installed: `MORE`, then the listed
/// programs.
pub const LIST_W: i32 = 200;
const LIST_ROWS: i32 = (APPS_H + PLACES_H - 10 - LABEL_H) / APP_ROW_H;
pub const MENU_H: i32 = 1 + MENU_HEADER_H + 1 + APPS_H + PLACES_H + 1 + MENU_FOOTER_H;

/// Rows of the menu that can be clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    App(usize),
    Place(usize),
    /// `MORE`, then `launchers::order()`.
    Listed(usize),
    Lock,
    Suspend,
    Restart,
    ShutDown,
}

/// The arcane menu, where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Menu(pub Rect);

impl Menu {
    pub fn app_row(&self, i: usize) -> Rect {
        let m = self.0;
        Rect::new(m.x, m.y + 1 + MENU_HEADER_H + 1 + 10 + LABEL_H + i as i32 * APP_ROW_H, MENU_W - 1, APP_ROW_H)
    }

    pub fn place_row(&self, i: usize) -> Rect {
        let m = self.0;
        let top = m.y + 1 + MENU_HEADER_H + 1 + APPS_H + 1 + 8 + LABEL_H;
        Rect::new(m.x, top + i as i32 * PLACE_ROW_H, MENU_W - 1, PLACE_ROW_H)
    }

    /// Row `i` of what is installed; empty when it does not fit.
    pub fn listed_row(&self, i: usize) -> Rect {
        let (col, row) = (i as i32 / LIST_ROWS, i as i32 % LIST_ROWS);
        let r = self.app_row(row as usize);
        let x = r.x + MENU_W + col * LIST_W;
        if x + LIST_W > self.0.right() { Rect::EMPTY } else { Rect::new(x, r.y, LIST_W - 1, r.h) }
    }

    pub fn footer(&self) -> Rect {
        let m = self.0;
        Rect::new(m.x, m.bottom() - MENU_FOOTER_H, MENU_W, MENU_FOOTER_H)
    }

    /// The room beside the footer's words, and for the pictures before two
    /// of them: none where the language's words are too long for them.
    pub fn footer_pads() -> (i32, i32) {
        let words: i32 = [t!("lock"), t!("suspend"), t!("restart"), t!("shut down")].into_iter().map(gfx::width).sum();
        if words + 4 * 24 + 2 * 20 + 28 <= MENU_W { (12, 20) } else { (8, 0) }
    }

    /// The footer's buttons on the right: restart, shut down.
    pub fn footer_buttons(&self) -> [Rect; 2] {
        let f = self.footer();
        let (pad, icon) = Self::footer_pads();
        let y = f.y + 12;
        let shut_w = pad + icon + gfx::width(t!("shut down")) + pad;
        let restart_w = pad + icon + gfx::width(t!("restart")) + pad;
        let shut = Rect::new(f.x + MENU_W - 16 - shut_w, y, shut_w, 28);
        let restart = Rect::new(shut.x - 8 - restart_w, y, restart_w, 28);
        [restart, shut]
    }

    /// Those on its left: lock, suspend.
    pub fn left_buttons(&self) -> [Rect; 2] {
        let f = self.footer();
        let pad = Self::footer_pads().0;
        let lock = Rect::new(f.x + 4, f.y + 12, pad + gfx::width(t!("lock")) + pad, 28);
        [lock, Rect::new(lock.right(), lock.y, pad + gfx::width(t!("suspend")) + pad, 28)]
    }

    pub fn row_rect(&self, row: Row) -> Rect {
        match row {
            Row::App(i) => self.app_row(i),
            Row::Place(i) => self.place_row(i),
            Row::Listed(i) => self.listed_row(i),
            Row::Lock => self.left_buttons()[0],
            Row::Suspend => self.left_buttons()[1],
            Row::Restart => self.footer_buttons()[0],
            Row::ShutDown => self.footer_buttons()[1],
        }
    }

    pub fn row_at(&self, x: i32, y: i32) -> Option<Row> {
        let rows = (0..APPS.len()).map(Row::App).chain((0..PLACES.len()).map(Row::Place)).chain((0..MORE.len() + launchers::order().len()).map(Row::Listed));
        rows.chain([Row::Lock, Row::Suspend, Row::Restart, Row::ShutDown]).find(|&r| self.row_rect(r).contains(x, y))
    }
}

/// What `Row::Listed(i)` opens.
pub fn listed(i: usize) -> Option<Item> {
    match MORE.get(i) {
        Some(m) => Some(m.0),
        None => launchers::order().get(i - MORE.len()).map(|&l| Item::Listed(l)),
    }
}

/// What a launcher on the taskbar stands for: an app (pinned, or running
/// and not pinned), or a window of a program that is not an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    App(Item),
    Window(u32),
}

pub const MAX_SLOTS: usize = taskbar::MAX_PINNED + MAX_WINDOWS;

#[derive(Clone, Copy)]
pub struct Slots {
    s: [Slot; MAX_SLOTS],
    n: usize,
}

impl Slots {
    pub fn as_slice(&self) -> &[Slot] {
        &self.s[..self.n]
    }

    fn push(&mut self, s: Slot) {
        if self.n < MAX_SLOTS && !self.as_slice().contains(&s) {
            self.s[self.n] = s;
            self.n += 1;
        }
    }
}

/// The app a window belongs to, if it is one.
pub fn item_of(kind: Kind) -> Option<Item> {
    match kind {
        Kind::Jyu => Some(Item::Jyu),
        Kind::Paint => Some(Item::Paint),
        Kind::App | Kind::View | Kind::Choose | Kind::Find => None,
        Kind::Settings => Some(Item::Settings),
        Kind::Browser => Some(Item::Browser),
        Kind::Files => Some(Item::Files),
        Kind::Edit => Some(Item::Edit),
        Kind::Store => Some(Item::Store),
        Kind::Music => Some(Item::Music),
        Kind::Monitor => Some(Item::Monitor),
        Kind::Calc => Some(Item::Calc),
        Kind::Camera => Some(Item::Camera),
        Kind::Listed(l) => Some(Item::Listed(l)),
    }
}

/// What a right-click menu was opened on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Slot(Slot),
    /// An app in the arcane menu, or a listed program.
    MenuApp(Item),
    /// The taskbar, between launchers.
    Bar,
}

/// The rows of a right-click menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Open,
    OpenNew,
    Pin,
    Unpin,
    Close,
    Edit,
    ShowDesktop,
}

pub const POPUP_W: i32 = 208;
pub const POPUP_HEADER: i32 = 24;
pub const POPUP_ROW: i32 = 28;
pub const POPUP_PAD: i32 = 4;
/// A separator: a line with 4 pixels above and below.
pub const POPUP_SEP: i32 = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Popup {
    pub target: Target,
    pub rect: Rect,
    choices: [Choice; 4],
    n: usize,
    /// The separator goes before this choice.
    pub sep: Option<usize>,
    pub hover: Option<usize>,
}

impl Popup {
    fn new(target: Target, choices: &[Choice], sep: Option<usize>) -> Popup {
        let mut c = [Choice::Open; 4];
        c[..choices.len()].copy_from_slice(choices);
        let h = POPUP_PAD + POPUP_HEADER + choices.len() as i32 * POPUP_ROW + sep.map_or(0, |_| POPUP_SEP) + POPUP_PAD;
        Popup { target, rect: Rect::new(0, 0, POPUP_W, h), choices: c, n: choices.len(), sep, hover: None }
    }

    pub fn choices(&self) -> &[Choice] {
        &self.choices[..self.n]
    }

    pub fn row(&self, i: usize) -> Rect {
        let r = self.rect;
        let sep = if self.sep.is_some_and(|s| i >= s) { POPUP_SEP } else { 0 };
        Rect::new(r.x + 1, r.y + POPUP_PAD + POPUP_HEADER + i as i32 * POPUP_ROW + sep, r.w - 2, POPUP_ROW)
    }

    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.n).find(|&i| self.row(i).contains(x, y))
    }

    fn area(&self) -> Rect {
        self.rect.inset(-halo(6))
    }
}

/// The launcher being dragged in edit mode.
#[derive(Clone, Copy)]
struct Moving {
    at: usize,
    moved: bool,
}

pub fn task_name(item: Item) -> &'static str {
    taskbar::app_name(item).unwrap_or("?")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// A left click in a window's content, at content coordinates.
    Click { id: u32, x: i32, y: i32 },
    /// A move while the button that clicked there stays down (drawing).
    DragTo { id: u32, x: i32, y: i32 },
    /// The left button went up after a click in `id`'s content (the
    /// pointer may be outside it by then).
    Release { id: u32, x: i32, y: i32 },
    /// The pointer moved over `id`'s content with no button down.
    Move { id: u32, x: i32, y: i32 },
    /// What is dragged is over this place of the window's content (`None`:
    /// over no window that was there when the drag began).
    Over(Option<(u32, i32, i32)>),
    /// It was let go of there, or over this launcher.
    Drop(Option<(u32, i32, i32)>, Option<Item>),
    /// The wheel turned over `id`'s content: clicks, positive down.
    Wheel { id: u32, dz: i32 },
    /// The close button: the owner decides (`remove` takes the window away).
    Close(u32),
    /// The maximize button: the owner is asked to draw `id` at this size
    /// (`resize` then), all the screen's (`full`) or the one before.
    Size { id: u32, w: i32, h: i32, full: bool },
    Open(Item),
    /// The login screen, until the password is given.
    Lock,
    Suspend,
    Restart,
    ShutDown,
    /// The taskbar's settings changed: save them.
    TaskbarChanged,
    /// The bar's sign of the desktops: all windows are shown.
    Overview,
    /// "more settings…": the settings window, at a section.
    Settings(crate::settings::Section),
}

#[derive(Clone, Copy)]
struct Drag {
    id: u32,
    dx: i32,
    dy: i32,
    /// Where the window was.
    from: Rect,
    /// The part of the screen it would take now.
    part: Option<Part>,
}

#[cfg_attr(test, derive(Clone))]
pub struct Desktop {
    windows: [Option<Window>; MAX_WINDOWS],
    /// Indices into `windows`, bottom to top.
    order: [usize; MAX_WINDOWS],
    count: usize,
    next_id: u32,
    pub menu_open: bool,
    pub hover: Option<Row>,
    drag: Option<Drag>,
    /// The window whose content the left button went down in.
    held: Option<u32>,
    /// Something is dragged from a window (`carry`): windows from this id on
    /// came after it began, and get nothing of it.
    carried: Option<u32>,
    /// The desktop shown, from 0.
    pub desk: u8,
    /// The last click on a title bar: which one, and when.
    title_click: (u32, u64),
    left: bool,
    right: bool,
    pub pointer: (i32, i32),
    damage: Region,
    /// Glass: what changed on or above the windows (`changed_from`).
    cells: Region,
    /// Glass: the windows (a bit for each slot) with something new under
    /// their pane.
    stale: u32,
    /// Glass: another number for each change under all windows.
    ground: u32,
    /// Glass: where something changed that may be under a sheet, and what
    /// changed on sheets (which one, and where) with nothing under them.
    beneath: Region,
    on_sheets: [(Rect, Rect); 4],
    /// The taskbar's settings.
    pub bar: Config,
    /// A hiding taskbar the pointer brought out.
    revealed: bool,
    pub popup: Option<Popup>,
    /// The taskbar's edit mode.
    pub editing: bool,
    moving: Option<Moving>,
    /// The height slider is held.
    sliding: bool,
    /// The launcher under the pointer.
    pub hover_launcher: Option<usize>,
    /// There is an account, so a password to lock the screen with.
    pub can_lock: bool,
    /// The window drawn with the focus.
    lit: Option<u32>,
}

impl Default for Desktop {
    fn default() -> Self {
        Self::new()
    }
}

impl Desktop {
    pub fn new() -> Desktop {
        Desktop {
            windows: [None; MAX_WINDOWS],
            order: [0; MAX_WINDOWS],
            count: 0,
            next_id: 1,
            menu_open: false,
            hover: None,
            drag: None,
            held: None,
            carried: None,
            desk: 0,
            title_click: (0, 0),
            left: false,
            right: false,
            pointer: (w() / 2, h() / 2),
            damage: Region::EMPTY,
            cells: Region::EMPTY,
            stale: 0,
            ground: 0,
            beneath: Region::EMPTY,
            on_sheets: [(Rect::EMPTY, Rect::EMPTY); 4],
            bar: Config::new(),
            revealed: false,
            popup: None,
            editing: false,
            moving: None,
            sliding: false,
            hover_launcher: None,
            can_lock: false,
            lit: None,
        }
    }

    /// What needs drawing again since the last call.
    pub fn take_damage(&mut self) -> Region {
        // The title and the cursor show which window has the keys.
        let focused = self.focused();
        if focused != self.lit {
            for id in [core::mem::replace(&mut self.lit, focused), focused].into_iter().flatten() {
                if let Some(area) = self.get(id).filter(|w| w.shows()).map(|w| w.area()) {
                    self.changed_from(self.level(id), area);
                }
            }
            // The top bar has its name.
            self.damage_above(self.layout().top);
        }
        if glass() {
            let damage = self.damage;
            for r in damage.iter() {
                self.ground = self.ground.wrapping_add(1);
                self.spread(0, r);
            }
        }
        core::mem::replace(&mut self.damage, Region::EMPTY)
    }

    /// Where `id` is among the windows, from the lowest.
    fn level(&self, id: u32) -> usize {
        self.windows().position(|w| w.id == id).unwrap_or(0)
    }

    /// `r` changed in the windows from the one at `from` up (`level`), or
    /// over them all: the glass of those under them is as it was.
    fn changed_from(&mut self, from: usize, r: Rect) {
        if !glass() {
            return self.damage(r);
        }
        let r = r.intersect(Rect::new(0, 0, w(), h()));
        self.cells.add(r);
        self.spread(from, r);
    }

    /// `r` changed over the windows (the bar, a menu, a toast), perhaps
    /// under another of these.
    pub fn damage_above(&mut self, r: Rect) {
        self.changed_from(MAX_WINDOWS, r);
    }

    /// Glass: `r` changed under the windows from `from` up (in the order
    /// they are drawn). A pane shows more than what is right behind it, so
    /// all of one over a change changes, and then the panes over that one.
    /// So may the sheets over them.
    fn spread(&mut self, from: usize, mut r: Rect) {
        for &slot in &self.order[..self.count][from.min(self.count)..] {
            let Some(w) = &self.windows[slot] else { continue };
            if w.shows() && !w.pane().intersect(r).is_empty() {
                r = r.union(w.pane());
                self.stale |= 1 << slot;
            }
        }
        self.beneath.add(r);
    }

    /// Glass: as `holds`, for a sheet (the dock, a menu) that was at `r`.
    pub fn sheet_holds(&self, r: Rect) -> bool {
        self.beneath.iter().all(|b| b.intersect(r).is_empty()) && self.on_sheets.iter().all(|&(on, what)| on == r || what.intersect(r).is_empty())
    }

    /// `r` changed on the sheet at `sheet` (and what sticks out of it).
    pub fn change_on(&mut self, sheet: Rect, r: Rect) {
        let free = self.on_sheets.iter_mut().find(|s| s.1.is_empty() || s.0 == sheet).filter(|_| glass());
        let Some(s) = free else { return self.damage_above(r) };
        *s = (sheet, s.1.union(r));
        self.damage_over(r);
    }

    /// Glass: may what was kept of window `id`'s pane at `frame` still be
    /// used? To ask of each after `take_damage`, before `fresh`.
    pub fn holds(&self, id: u32, frame: Rect) -> bool {
        self.slot(id).is_some_and(|s| self.stale >> s & 1 == 0 && self.windows[s].is_some_and(|w| w.frame == frame && w.clear && w.shows()))
    }

    /// Glass: what `w`'s pane is drawn from now.
    pub fn behind(&self, w: &Window) -> Behind {
        let mut b = Behind { id: w.id, frame: w.frame, lit: self.focused() == Some(w.id), ground: self.ground, windows: [(0, 0, Rect::EMPTY); MAX_WINDOWS] };
        for (to, u) in b.windows.iter_mut().zip(self.windows().take_while(|u| u.id != w.id).filter(|u| u.shows())) {
            *to = (u.id, u.look, u.frame);
        }
        b
    }

    /// Glass: whoever keeps panes knows which are no longer right.
    pub fn fresh(&mut self) {
        self.stale = 0;
        self.beneath = Region::EMPTY;
        self.on_sheets = [(Rect::EMPTY, Rect::EMPTY); 4];
    }

    /// Glass: what changed on windows since the last call, and nothing
    /// under it.
    pub fn take_cells(&mut self) -> Region {
        core::mem::replace(&mut self.cells, Region::EMPTY)
    }

    /// Glass: `r`, larger until each pane it touches is whole in it: a pane
    /// is drawn from all that is under it. Not a window's that is `kept`, nor
    /// a sheet's that is `laid`, nor of those `over` the desktop.
    pub fn grow(&self, r: Rect, over: &[Rect], kept: impl Fn(&Window) -> bool, laid: impl Fn(Rect) -> bool) -> Rect {
        let l = self.layout();
        let mut panes = [Rect::EMPTY; MAX_WINDOWS + 6];
        panes[0] = l.top;
        if l.shown {
            panes[1] = l.bar;
        }
        panes[2] = self.tip().map_or(Rect::EMPTY, |t| t.1);
        if self.menu_open {
            panes[3] = self.menu().0;
        }
        panes[4] = self.popup.map_or(Rect::EMPTY, |p| p.rect);
        if self.editing {
            panes[5] = self.edit_box().0;
        }
        for p in panes[..6].iter_mut().filter(|p| laid(**p)) {
            *p = Rect::EMPTY;
        }
        for (p, w) in panes[6..].iter_mut().zip(self.windows()) {
            if w.shows() && !kept(w) {
                *p = w.pane();
            }
        }
        let screen = Rect::new(0, 0, w(), h());
        let mut r = r;
        loop {
            let next = panes.iter().chain(over.iter().filter(|p| !laid(**p))).map(|p| p.intersect(screen)).filter(|p| !p.intersect(r).is_empty()).fold(r, |r, p| r.union(p));
            if next == r {
                return r;
            }
            r = next;
        }
    }

    /// Glass: `r`, grown, in parts to draw one after the other: the window in
    /// front, if its pane is `kept`, and what is round it. So nothing is
    /// drawn under that one. All at once if a pane would be in two of them.
    pub fn parts(&self, r: Rect, grow: impl Fn(Rect) -> Rect, kept: impl Fn(&Window) -> bool) -> [Rect; 5] {
        let f = self.windows().filter(|w| w.shows()).last().filter(|w| kept(w)).map_or(Rect::EMPTY, |w| w.frame.intersect(r));
        let side = |x: i32, to: i32| Rect::new(x, f.y, to - x, f.h);
        let line = |y: i32, to: i32| Rect::new(r.x, y, r.w, to - y);
        let parts = [line(r.y, f.y), side(r.x, f.x), f, side(f.right(), r.right()), line(f.bottom(), r.bottom())];
        if f.is_empty() || parts.iter().any(|&p| !p.is_empty() && grow(p) != p) {
            return [r, Rect::EMPTY, Rect::EMPTY, Rect::EMPTY, Rect::EMPTY];
        }
        parts
    }

    /// Glass: the name shown by the launcher under the pointer, and where.
    pub fn tip(&self) -> Option<(&str, Rect)> {
        let i = self.hover_launcher.filter(|_| glass() && !self.menu_open && self.popup.is_none() && !self.editing)?;
        let slots = self.slots();
        let name = match *slots.as_slice().get(i)? {
            Slot::App(item) => tr(task_name(item)),
            Slot::Window(id) => self.get(id)?.title.as_str(),
        };
        let l = self.layout();
        l.shown.then(|| (name, l.tip(i, name.chars().count())))
    }

    /// Glass or not from now on: the frames change, what is in them not.
    pub fn restyle(&mut self, on: bool) {
        let old = title_h();
        crate::appearance::set_glass(on);
        let more = title_h() - old;
        for slot in 0..MAX_WINDOWS {
            if let Some(mut w) = self.windows[slot] {
                w.frame.h += more;
                w.frame = self.clamped(w.frame);
                if let Some(b) = &mut w.before {
                    b.h += more;
                }
                w.asked = None;
                self.windows[slot] = Some(w);
            }
        }
        self.hover_launcher = None;
        self.damage(Rect::new(0, 0, w(), h()));
    }

    pub fn damage(&mut self, r: Rect) {
        self.damage.add(r.intersect(Rect::new(0, 0, w(), h())));
    }

    /// All is drawn again, the panes that were kept too.
    pub fn redraw(&mut self) {
        self.stale = !0;
        self.damage(Rect::new(0, 0, w(), h()));
    }

    /// The whole taskbar, shown or not, and where it is with its shadow.
    fn bar_area(&self) -> (Rect, Rect) {
        if glass() {
            // With room for one launcher more than now.
            let r = taskbar::layout(&self.bar, w(), h(), true, self.slots().n).bar;
            return (r, r.inset(-halo(0) - 48));
        }
        let b = taskbar::layout(&self.bar, w(), h(), true, 0).bar;
        // The corners of a rounded arcane button's accent line go past it.
        (b, Rect::new(b.x - 1, b.y - 1, b.w + 2, b.h + 2))
    }

    fn damage_bar(&mut self) {
        self.damage_above(self.bar_area().1);
    }

    /// What is on the taskbar changed, not its size.
    fn marks_changed(&mut self) {
        let (bar, area) = self.bar_area();
        self.change_on(bar, area);
    }

    /// New taskbar settings: everything moves.
    pub fn set_bar(&mut self, c: Config) {
        self.bar = c;
        for slot in 0..MAX_WINDOWS {
            if let Some(w) = self.windows[slot] {
                let frame = self.clamped(w.frame);
                self.windows[slot].as_mut().unwrap().frame = frame;
            }
        }
        self.hover_launcher = None;
        self.damage(Rect::new(0, 0, w(), h()));
    }

    /// The listed programs changed: those which are gone are pinned no more
    /// (true if one was: the taskbar's file changes).
    pub fn listed_changed(&mut self) -> bool {
        let gone = |item| taskbar::app_name(item).is_none();
        for w in self.windows.iter_mut().flatten() {
            if item_of(w.kind).is_some_and(gone) {
                w.kind = Kind::App;
            }
        }
        self.set_popup(None);
        self.hover = None;
        self.moving = None;
        let mut bar = self.bar;
        while let Some(&item) = bar.pinned().iter().find(|&&i| gone(i)) {
            bar.unpin(item);
        }
        let changed = bar != self.bar;
        // Draws everything again: the menu may be another size.
        self.set_bar(bar);
        changed
    }

    /// The launchers: pinned apps, then running windows that are not.
    pub fn slots(&self) -> Slots {
        let mut s = Slots { s: [Slot::Window(0); MAX_SLOTS], n: 0 };
        for &item in self.bar.pinned() {
            s.push(Slot::App(item));
        }
        for w in self.windows.iter().flatten().filter(|w| w.kind != Kind::Find) {
            s.push(match item_of(w.kind) {
                Some(item) => Slot::App(item),
                None => Slot::Window(w.id),
            });
        }
        s
    }

    /// The windows a launcher stands for, bottom to top.
    pub fn slot_windows(&self, s: Slot) -> impl Iterator<Item = &Window> + '_ {
        self.windows().filter(move |w| match s {
            Slot::App(item) => item_of(w.kind) == Some(item),
            Slot::Window(id) => w.id == id,
        })
    }

    /// A window covers where the taskbar goes.
    fn covered(&self) -> bool {
        let b = taskbar::layout(&self.bar, w(), h(), true, self.slots().n).bar;
        self.windows().any(|w| w.shows() && !w.frame.intersect(b).is_empty())
    }

    /// The taskbar shows (rather than a line on the edge).
    pub fn shown(&self) -> bool {
        match self.bar.visibility {
            Visibility::Always => true,
            _ if self.editing || self.menu_open || self.popup.is_some() || self.revealed => true,
            Visibility::AutoHide => false,
            Visibility::Dodge => !self.covered(),
        }
    }

    pub fn layout(&self) -> Layout {
        taskbar::layout(&self.bar, w(), h(), self.shown(), self.slots().n)
    }

    pub fn menu(&self) -> Menu {
        let l = self.layout();
        let fit = (w() - if l.vertical() { l.bar.w } else { 0 } - MENU_W) / LIST_W;
        let columns = ((MORE.len() + launchers::order().len()) as i32 + LIST_ROWS - 1) / LIST_ROWS;
        Menu(l.menu(MENU_W + columns.min(fit) * LIST_W, MENU_H))
    }

    pub fn edit_box(&self) -> EditBox {
        EditBox(self.layout().edit_box())
    }

    pub fn clock_rect(&self) -> Rect {
        self.layout().clock.unwrap_or(Rect::EMPTY)
    }

    pub fn volume_rect(&self) -> Rect {
        self.layout().volume.unwrap_or(Rect::EMPTY)
    }

    /// The launcher at `x, y`.
    fn launcher_at(&self, l: &Layout, x: i32, y: i32) -> Option<usize> {
        if !l.shown {
            return None;
        }
        (0..self.slots().n).find(|&i| l.launcher(i).contains(x, y))
    }

    /// Opens a window whose content is `w` x `h`. `None` if
    /// `MAX_WINDOWS` are open.
    pub fn add(&mut self, owner: Owner, kind: Kind, title: &str, w: i32, h: i32) -> Option<u32> {
        let slot = self.windows.iter().position(|w| w.is_none())?;
        let (fw, fh) = (w + 2, h + title_h() + 3);
        let k = self.count as i32;
        let work = taskbar::layout(&self.bar, self::w(), self::h(), true, 0).work;
        let (x, y) = match (owner, kind) {
            // The settings and the search in the middle of the work area.
            (_, Kind::Settings | Kind::Find) => ((work.w - fw).max(0) / 2, (work.h - fh).max(0) / 2),
            (Owner::Jyu, _) => (300, 57),
            // Cascaded, but a big window moves up and left to fit.
            (Owner::Task(_), _) => ((160 + 32 * k).min(work.w - fw).max(0), (90 + 32 * k).min(work.h - fh).max(0)),
        };
        let frame = Rect::new(work.x + x, work.y + y, fw, fh);
        let id = self.next_id;
        self.next_id += 1;
        self.windows[slot] = Some(Window { id, owner, kind, title: Title::new(title), frame, minimized: false, desk: self.desk, away: false, clear: matches!(kind, Kind::Jyu | Kind::Settings), sizable: false, before: None, part: (0, 0), asked: None, look: 0 });
        self.order[self.count] = slot;
        self.count += 1;
        let frame = self.clamped(frame);
        self.windows[slot].as_mut().unwrap().frame = frame;
        self.changed_from(self.count - 1, self.windows[slot].unwrap().area());
        self.damage_bar();
        Some(id)
    }

    /// The content size a program's window gets when it asks for `w` x
    /// `h`: `None` under the minimum or over the maximum, else as asked but
    /// no larger than the work area (the screen less the taskbar) holds,
    /// and never under the minimum.
    pub fn app_size(&self, w: i64, h: i64) -> Option<(i32, i32)> {
        let sizes = (APP_MIN_W as i64..=APP_MAX_W as i64).contains(&w) && (APP_MIN_H as i64..=APP_MAX_H as i64).contains(&h);
        sizes.then(|| self.fit(w as i32, h as i32))
    }

    /// Where a window that fills the screen goes.
    fn work(&self) -> Rect {
        taskbar::layout(&self.bar, self::w(), self::h(), true, 0).work
    }

    /// Content `w` x `h`, less if the screen is smaller.
    pub fn fit(&self, w: i32, h: i32) -> (i32, i32) {
        let (fit_w, fit_h) = inside(self.work());
        (w.min(fit_w).max(APP_MIN_W), h.min(fit_h).max(APP_MIN_H))
    }

    /// `id` may fill the screen: its owner follows `Action::Size`.
    pub fn set_sizable(&mut self, id: u32) {
        let Some(slot) = self.slot(id) else { return };
        let w = self.windows[slot].as_mut().unwrap();
        w.sizable = true;
        w.look = w.look.wrapping_add(1);
        let bar = w.title_bar();
        self.changed_from(self.level(id) + 1, bar);
    }

    /// `id` is glass all over from now on.
    pub fn set_clear(&mut self, id: u32) {
        let Some(slot) = self.slot(id) else { return };
        let w = self.windows[slot].as_mut().unwrap();
        w.clear = true;
        w.look = w.look.wrapping_add(1);
        let area = w.area();
        self.changed_from(self.level(id), area);
    }

    /// The size `id`'s owner was asked to draw it at.
    pub fn asked(&self, id: u32) -> Option<(i32, i32)> {
        self.get(id).and_then(|w| w.asked).map(|a| inside(a.0))
    }

    fn toggle_full(&mut self, id: u32) -> Action {
        match self.get(id).and_then(|w| w.before) {
            Some(before) => self.ask(id, before, None),
            None => self.ask(id, self.work(), Some((0, 0))),
        }
    }

    /// `id`'s owner is to draw it for the frame `to`.
    fn ask(&mut self, id: u32, to: Rect, part: Option<Part>) -> Action {
        let Some(slot) = self.slot(id) else { return Action::None };
        self.windows[slot].as_mut().unwrap().asked = Some((to, part));
        let (w, h) = inside(to);
        if inside(self.windows[slot].unwrap().frame) == (w, h) {
            // Only the place is another: nothing for its owner to draw.
            self.resize(id, w, h);
            return Action::None;
        }
        Action::Size { id, w, h, full: part.is_some() }
    }

    /// Where part `p` of the screen is.
    fn part(&self, p: Part) -> Rect {
        let half = |at: i32, len: i32, p: i8| match p {
            0 => (at, len),
            -1 => (at, len / 2),
            _ => (at + len / 2, len - len / 2),
        };
        let r = self.work();
        let ((x, w), (y, h)) = (half(r.x, r.w, p.0), half(r.y, r.h, p.1));
        Rect::new(x, y, w, h)
    }

    /// Super and an arrow (`dx, dy`): the window with the keys goes to that
    /// half of the screen, or from a half to that quarter; up again fills
    /// the screen, down at the bottom or from there puts it back.
    pub fn snap(&mut self, dx: i8, dy: i8) -> Action {
        let Some(w) = self.focused().and_then(|id| self.get(id)).filter(|w| w.sizable).copied() else { return Action::None };
        // Two keys may come before the owner has followed the first.
        let now = w.asked.map_or(w.before.map(|_| w.part), |a| a.1);
        let to = match (now, dx, dy) {
            (None | Some((0, _)), 0, 1) => None,
            (None | Some((0, _)), 0, _) => Some((0, 0)),
            (Some((_, v)), 1 | -1, _) => Some((dx, v)),
            (None, ..) => Some((dx, 0)),
            (Some((h, v)), _, _) => match v + dy {
                2 => None,
                -2 => Some((0, 0)),
                v => Some((h, v)),
            },
        };
        match (to, w.before) {
            (Some(p), _) => self.ask(w.id, self.part(p), Some(p)),
            (None, Some(before)) => self.ask(w.id, before, None),
            (None, None) => Action::None,
        }
    }

    /// The part of the screen that a window dragged to `x, y` takes.
    fn edge(x: i32, y: i32) -> Option<Part> {
        let side = |at: i32, len: i32, room: i32| (at >= len - room) as i8 - (at < room) as i8;
        match side(x, w(), SNAP) {
            0 => (y < SNAP).then_some((0, 0)),
            h => Some((h, side(y, self::h(), self::h() / 4))),
        }
    }

    /// Where the window that is dragged goes if it is let go of now.
    pub fn preview(&self) -> Option<Rect> {
        self.drag.and_then(|d| d.part).map(|p| self.part(p))
    }

    /// The preview at `p` comes or goes: over the windows, under the sheets.
    fn preview_changed(&mut self, p: Part) {
        let r = self.part(p);
        self.damage_above(r);
    }

    /// The window dragged as `d` is let go of.
    fn dropped(&mut self, d: Drag) -> Action {
        let Some(w) = self.get(d.id).copied() else { return Action::None };
        if let Some(p) = d.part {
            self.preview_changed(p);
            // It comes back to where it was dragged from, not to the edge.
            let slot = self.slot(d.id).unwrap();
            self.windows[slot].as_mut().unwrap().before.get_or_insert(d.from);
            return self.ask(d.id, self.part(p), Some(p));
        }
        match w.before {
            // Taken off its place: its own size again, under the pointer.
            Some(b) if (w.frame.x, w.frame.y) != (self.part(w.part).x, self.part(w.part).y) => {
                let x = w.frame.x + d.dx - b.w * d.dx / w.frame.w;
                self.ask(d.id, Rect::new(x, w.frame.y, b.w, b.h), None)
            }
            _ => Action::None,
        }
    }

    /// The wheel turned `dz` clicks (positive down) with the pointer where
    /// it is.
    pub fn wheel(&self, dz: i32) -> Action {
        match self.under() {
            Some((id, ..)) if dz != 0 => Action::Wheel { id, dz },
            _ => Action::None,
        }
    }

    /// The window whose content is under the pointer, and where in it: none
    /// if a menu is open or the taskbar is under it.
    pub fn under(&self) -> Option<(u32, i32, i32)> {
        let (x, y) = self.pointer;
        if self.menu_open || self.popup.is_some() || self.editing || self.drag.is_some() {
            return None;
        }
        let l = self.layout();
        if l.takes(x, y) {
            return None;
        }
        self.content_at(x, y).map(|w| (w.id, x - w.content().x, y - w.content().y))
    }

    /// The window on top at `x, y`, if that point is in its content.
    fn content_at(&self, x: i32, y: i32) -> Option<&Window> {
        self.windows().filter(|w| w.shows() && w.frame.contains(x, y)).last().filter(|w| w.content().contains(x, y))
    }

    /// Like `add`, but the new window goes just below the top one, so it
    /// does not take the keys (a program the user did not just start).
    pub fn add_behind(&mut self, owner: Owner, kind: Kind, title: &str, w: i32, h: i32) -> Option<u32> {
        let top = self.focused();
        let id = self.add(owner, kind, title, w, h)?;
        if let Some(at) = self.order[..self.count].iter().position(|&s| self.windows[s].is_some_and(|w| Some(w.id) == top)) {
            self.order[at..self.count].rotate_right(1);
            self.changed_from(at, self.get(id)?.area());
        }
        Some(id)
    }

    fn slot(&self, id: u32) -> Option<usize> {
        self.windows.iter().position(|w| matches!(w, Some(w) if w.id == id))
    }

    pub fn get(&self, id: u32) -> Option<&Window> {
        self.slot(id).and_then(|s| self.windows[s].as_ref())
    }

    /// Takes the window away.
    pub fn remove(&mut self, id: u32) {
        let Some(slot) = self.slot(id) else { return };
        self.changed_from(self.level(id), self.windows[slot].unwrap().area());
        self.damage_bar();
        self.windows[slot] = None;
        let at = self.order[..self.count].iter().position(|&s| s == slot).unwrap();
        self.order.copy_within(at + 1..self.count, at);
        self.count -= 1;
        if matches!(self.drag, Some(d) if d.id == id) {
            self.drag = None;
        }
        if self.held == Some(id) {
            self.held = None;
        }
        // Its right-click menu goes with it.
        if matches!(self.popup, Some(p) if p.target == Target::Slot(Slot::Window(id))) {
            self.set_popup(None);
        }
    }

    /// The windows, bottom to top.
    pub fn windows(&self) -> impl Iterator<Item = &Window> + '_ {
        self.order[..self.count].iter().map(move |&s| self.windows[s].as_ref().unwrap())
    }

    /// The window that gets the keys: the top one that is not minimized.
    pub fn focused(&self) -> Option<u32> {
        self.windows().filter(|w| w.shows()).last().map(|w| w.id)
    }

    /// Shows desktop `n` instead. A window that is dragged comes too.
    pub fn show_desk(&mut self, n: u8) {
        if n == self.desk || n >= DESKS {
            return;
        }
        self.set_menu(false);
        self.set_popup(None);
        self.desk = n;
        let dragged = self.drag.map(|d| d.id);
        for w in self.windows.iter_mut().flatten() {
            if Some(w.id) == dragged {
                w.desk = n;
            }
            w.away = w.desk != n;
        }
        self.damage(Rect::new(0, 0, w(), h()));
    }

    /// The window with the keys goes to desktop `n`, and the user with it.
    pub fn send_to_desk(&mut self, n: u8) {
        if n >= DESKS {
            return;
        }
        if let Some(id) = self.focused() {
            let slot = self.slot(id).unwrap();
            self.windows[slot].as_mut().unwrap().desk = n;
            self.raise(id);
        }
        self.show_desk(n);
    }

    /// The bar's sign: which desktops have windows.
    pub fn desks(&self) -> [bool; DESKS as usize] {
        core::array::from_fn(|n| self.windows().any(|w| w.desk as usize == n))
    }

    /// Shows `id` on top of the others, on its desktop.
    pub fn raise(&mut self, id: u32) {
        let Some(slot) = self.slot(id) else { return };
        self.show_desk(self.windows[slot].unwrap().desk);
        let at = self.order[..self.count].iter().position(|&s| s == slot).unwrap();
        let was_top = at + 1 == self.count;
        let w = self.windows[slot].as_mut().unwrap();
        if was_top && !w.minimized {
            return;
        }
        w.minimized = false;
        let area = w.area();
        // Those it was under, and itself.
        self.changed_from(at, area);
        self.order.copy_within(at + 1..self.count, at);
        self.order[self.count - 1] = slot;
        self.marks_changed();
    }

    /// Alt+Tab, `n` being the Tabs since Alt went down: the window before
    /// this one, then the one before that, and so on; the minimized last.
    /// Those of other desktops stay there.
    pub fn next_window(&mut self, n: usize) {
        let mut ids = [0; MAX_WINDOWS];
        let mut len = 0;
        for minimized in [false, true] {
            for w in self.order[..self.count].iter().rev().map(|&s| self.windows[s].as_ref().unwrap()) {
                if w.minimized == minimized && !w.away {
                    ids[len] = w.id;
                    len += 1;
                }
            }
        }
        let n = if self.focused().is_some() { n } else { 0 };
        if len > 0 {
            self.raise(ids[n.min(len - 1)]);
        }
    }

    pub fn minimize(&mut self, id: u32) {
        if let Some(slot) = self.slot(id) {
            let w = self.windows[slot].as_mut().unwrap();
            w.minimized = true;
            let area = w.area();
            self.changed_from(self.level(id), area);
            self.marks_changed();
        }
    }

    fn minimize_all(&mut self) {
        let ids: [Option<u32>; MAX_WINDOWS] = core::array::from_fn(|i| self.windows[i].filter(|w| w.shows()).map(|w| w.id));
        for id in ids.into_iter().flatten() {
            self.minimize(id);
        }
    }

    /// Something in `id`'s content changed.
    pub fn content_changed(&mut self, id: u32, r: Rect) {
        if let Some(slot) = self.slot(id) {
            let w = self.windows[slot].as_mut().unwrap();
            w.look = w.look.wrapping_add(1);
            if w.shows() {
                let c = w.content();
                let r = r.offset(c.x, c.y).intersect(c).intersect(Rect::new(0, 0, self::w(), self::h()));
                self.changed_from(self.level(id) + 1, r);
            }
        }
    }

    /// A new title for `id`.
    pub fn set_title(&mut self, id: u32, title: &str) {
        let Some(slot) = self.slot(id) else { return };
        let w = self.windows[slot].as_mut().unwrap();
        w.title = Title::new(title);
        w.look = w.look.wrapping_add(1);
        let r = w.title_bar();
        self.changed_from(self.level(id) + 1, r);
        self.damage_above(self.layout().top);
        self.marks_changed();
    }

    /// Gives `id` a content of `w` x `h` (as `app_size` makes it fit); its
    /// top left corner stays. Returns the size it got.
    pub fn resize(&mut self, id: u32, w: i32, h: i32) -> Option<(i32, i32)> {
        let slot = self.slot(id)?;
        let (w, h) = self.fit(w, h);
        let old = self.windows[slot].unwrap();
        // As asked: there, too, also if it took a slightly other size.
        let asked = old.asked;
        let at = asked.map_or(old.frame, |a| a.0);
        let frame = self.clamped(Rect::new(at.x, at.y, w + 2, h + title_h() + 3));
        if frame != old.frame {
            self.changed_from(self.level(id), old.area());
            let new = self.windows[slot].as_mut().unwrap();
            new.frame = frame;
            new.look = new.look.wrapping_add(1);
            new.asked = None;
            // One that fills the screen or a part, and does so of another size.
            let part = asked.and_then(|a| a.1);
            new.before = part.map(|_| old.before.unwrap_or(old.frame));
            new.part = part.unwrap_or_default();
            self.changed_from(self.level(id), self.windows[slot].unwrap().area());
        }
        Some((w, h))
    }

    /// A program wants what the button went down on in its window `id` to be
    /// dragged. Only while the button is down there.
    pub fn carry(&mut self, id: u32) -> bool {
        if self.held != Some(id) || !self.left {
            return false;
        }
        self.held = None;
        self.carried = Some(self.next_id);
        true
    }

    /// Is something dragged from a window?
    pub fn carries(&self) -> bool {
        self.carried.is_some()
    }

    /// The drag ends, with nothing given to anyone.
    pub fn uncarry(&mut self) {
        self.carried = None;
    }

    /// `r` changed over all that is on the desktop: no pane under it did.
    pub fn damage_over(&mut self, r: Rect) {
        self.cells.add(r.intersect(Rect::new(0, 0, w(), h())));
    }

    /// The screen has another size (`set_size`): what is open closes,
    /// windows that filled it are asked to fill the new one, those too large
    /// for it to be smaller, and all come back in sight.
    pub fn screen_changed(&mut self) -> [Option<Action>; MAX_WINDOWS] {
        self.set_editing(false);
        (self.menu_open, self.popup, self.hover, self.hover_launcher) = (false, None, None, None);
        (self.drag, self.carried, self.moving, self.sliding) = (None, None, None, false);
        self.pointer = (self.pointer.0.clamp(0, w() - 1), self.pointer.1.clamp(0, h() - 1));
        let work = self.work();
        let inner = |f: Rect| {
            let to = |at: i32, len: i32, from: i32, room: i32| at.min(from + room - len).max(from);
            Rect::new(to(f.x, f.w, work.x, work.w), to(f.y, f.h, work.y, work.h), f.w, f.h)
        };
        let parts: [Rect; MAX_WINDOWS] = core::array::from_fn(|slot| self.windows[slot].map_or(work, |w| self.part(w.part)));
        let asks = core::array::from_fn(|slot| {
            let win = self.windows[slot].as_mut()?;
            win.frame = inner(win.frame);
            let full = win.before.is_some();
            win.before = win.before.map(inner);
            let smaller = Rect::new(win.frame.x, win.frame.y, win.frame.w.min(work.w), win.frame.h.min(work.h));
            let to = if full { parts[slot] } else { smaller };
            win.asked = (win.sizable && to != win.frame).then_some((to, full.then_some(win.part)));
            win.asked?;
            let (w, h) = inside(to);
            Some(Action::Size { id: win.id, w, h, full })
        });
        self.damage = Region::EMPTY;
        self.cells = Region::EMPTY;
        self.stale = !0;
        self.damage(Rect::new(0, 0, w(), h()));
        asks
    }

    /// The window frame at `frame`, moved so that enough of its title bar
    /// stays where windows go to grab it again.
    fn clamped(&self, frame: Rect) -> Rect {
        let work = taskbar::layout(&self.bar, w(), h(), true, 0).work;
        let x = frame.x.clamp(work.x + KEEP_VISIBLE - frame.w, work.right() - KEEP_VISIBLE);
        let y = frame.y.clamp(work.y, (work.bottom() - title_h() - 2).max(work.y));
        Rect::new(x, y, frame.w, frame.h)
    }

    fn set_menu(&mut self, open: bool) {
        if self.menu_open != open {
            self.damage_tip();
            self.menu_open = open;
            self.hover = None;
            let m = self.menu().0;
            self.damage_above(m.inset(-halo(7)));
            // The rose is lit while its menu is open.
            self.damage_above(self.layout().top);
            self.marks_changed();
        }
    }

    /// Super alone: the menu, its first row chosen, or none.
    pub fn toggle_menu(&mut self) {
        self.set_popup(None);
        self.set_menu(!self.menu_open);
        self.hover = self.menu_open.then_some(Row::App(0));
    }

    /// A key while the menu is open: the arrows go to the row beside, Enter
    /// opens it.
    pub fn menu_key(&mut self, k: Key) -> Action {
        const FOOT: [Row; 4] = [Row::Lock, Row::Suspend, Row::Restart, Row::ShutDown];
        let m = self.menu();
        let Some(row) = self.hover.filter(|_| k != Key::Enter) else {
            if k != Key::Enter {
                self.hover = Some(Row::App(0));
                self.change_on(m.0, m.row_rect(Row::App(0)));
            }
            return self.hover.filter(|_| k == Key::Enter).map_or(Action::None, |r| self.open_row(r));
        };
        let mut left = [Row::Lock; APPS.len() + PLACES.len() + FOOT.len()];
        let all = (0..APPS.len()).map(Row::App).chain((0..PLACES.len()).map(Row::Place)).chain(FOOT);
        left.iter_mut().zip(all).for_each(|(to, r)| *to = r);
        let at = left.iter().position(|&r| r == row);
        let step = |by: isize| match row {
            Row::Listed(i) => i.checked_add_signed(by).filter(|&i| listed(i).is_some()).map(Row::Listed),
            _ => at.and_then(|at| left.get(at.checked_add_signed(by)?).copied()),
        };
        let r = m.row_rect(row);
        let beside = |x| m.row_at(x, r.y + r.h / 2);
        let new = match k {
            Key::Up => step(-1),
            Key::Down => step(1),
            Key::Left if FOOT.contains(&row) => step(-1),
            Key::Right if FOOT.contains(&row) => step(1),
            Key::Left => beside(r.x - 2),
            // (A narrow place's row may be beside no app.)
            Key::Right => beside(r.right() + 2),
            _ => None,
        };
        if let Some(new) = new.filter(|&n| !m.row_rect(n).is_empty()) {
            self.hover = Some(new);
            for row in [row, new] {
                self.change_on(m.0, m.row_rect(row));
            }
        }
        Action::None
    }

    /// The menu's row `row` was clicked: the menu goes.
    fn open_row(&mut self, row: Row) -> Action {
        let action = match row {
            Row::App(i) => Action::Open(APPS[i].0),
            Row::Place(i) => Action::Open(PLACES[i].0),
            Row::Listed(i) => listed(i).map_or(Action::None, Action::Open),
            Row::Lock if self.can_lock => Action::Lock,
            Row::Lock => return Action::None,
            Row::Suspend => Action::Suspend,
            Row::Restart => Action::Restart,
            Row::ShutDown => Action::ShutDown,
        };
        self.set_menu(false);
        action
    }

    /// The open menu closes, the last one first.
    pub fn dismiss(&mut self) {
        if self.popup.is_some() {
            self.set_popup(None);
        } else {
            self.set_menu(false);
        }
    }

    /// The name by the launcher under the pointer comes or goes.
    fn damage_tip(&mut self) {
        if let Some(i) = self.hover_launcher.filter(|_| glass()) {
            let l = self.layout();
            self.change_on(l.bar, l.hover_area(i));
        }
    }

    fn set_popup(&mut self, p: Option<Popup>) {
        self.damage_tip();
        if let Some(old) = self.popup {
            self.damage_above(old.area());
        }
        if let Some(new) = p {
            self.damage_above(new.area());
        }
        self.popup = p;
    }

    pub fn set_editing(&mut self, on: bool) {
        if self.editing != on {
            self.damage_tip();
            self.editing = on;
            self.moving = None;
            self.sliding = false;
            self.set_menu(false);
            self.set_popup(None);
            let e = self.edit_box().0;
            self.damage_above(e.inset(-halo(6)));
            self.damage_bar();
        }
    }

    /// The pointer is at `x, y` (clamped to the screen) with the left and
    /// right buttons up or down, at `now` ms.
    pub fn pointer(&mut self, x: i32, y: i32, left: bool, right: bool, now: u64) -> Action {
        let (x, y) = (x.clamp(0, w() - 1), y.clamp(0, h() - 1));
        let shown = self.shown();
        let launchers = self.slots().n;
        let action = self.pointer_at(x, y, left, right, now);
        // A hiding taskbar comes out at its edge and goes when left.
        if self.bar.visibility != Visibility::Always {
            let l = taskbar::layout(&self.bar, w(), h(), true, launchers);
            if l.hidden_line().contains(x, y) {
                self.revealed = true;
            } else if !(if glass() { l.bar.inset(-taskbar::DOCK_EDGE) } else { l.bar }).contains(x, y) {
                self.revealed = false;
            }
        }
        if self.shown() != shown || self.slots().n != launchers {
            self.damage_bar();
        }
        self.track_hover(x, y);
        action
    }

    fn track_hover(&mut self, x: i32, y: i32) {
        let l = self.layout();
        let at = self.launcher_at(&l, x, y);
        if at != self.hover_launcher {
            for i in [self.hover_launcher, at].into_iter().flatten() {
                self.change_on(l.bar, l.hover_area(i));
            }
            self.hover_launcher = at;
        }
        if self.menu_open && self.popup.is_none() {
            let m = self.menu();
            let hover = m.row_at(x, y);
            if hover != self.hover {
                for r in [self.hover, hover].into_iter().flatten() {
                    self.change_on(m.0, m.row_rect(r));
                }
                self.hover = hover;
            }
        }
        if let Some(mut p) = self.popup {
            let hover = p.row_at(x, y);
            if hover != p.hover {
                for i in [p.hover, hover].into_iter().flatten() {
                    self.change_on(p.rect, p.row(i));
                }
                p.hover = hover;
                self.popup = Some(p);
            }
        }
    }

    fn pointer_at(&mut self, x: i32, y: i32, left: bool, right: bool, now: u64) -> Action {
        self.pointer = (x, y);
        let pressed = left && !self.left;
        let released = !left && self.left;
        let right_pressed = right && !self.right;
        self.left = left;
        self.right = right;
        if let Some(newer) = self.carried {
            let at = self.under().filter(|u| u.0 < newer);
            if left {
                return Action::Over(at);
            }
            self.carried = None;
            let slot = self.launcher_at(&self.layout(), x, y).map(|i| self.slots().as_slice()[i]);
            return Action::Drop(at, slot.and_then(|s| if let Slot::App(item) = s { Some(item) } else { None }));
        }
        if let Some(d) = self.drag {
            if !left {
                self.drag = None;
                return self.dropped(d);
            }
            let slot = self.slot(d.id).unwrap();
            let old = self.windows[slot].unwrap().frame;
            // One that fills its place takes more than a click to move.
            let far = (x - d.dx - old.x).abs().max((y - d.dy - old.y).abs());
            if far == 0 || self.windows[slot].is_some_and(|w| w.before.is_some() && self.part(w.part) == old) && far < SNAP {
                return Action::None;
            }
            let part = Self::edge(x, y).filter(|_| self.windows[slot].unwrap().sizable);
            if part != d.part {
                for p in [d.part, part].into_iter().flatten() {
                    self.preview_changed(p);
                }
                self.drag = Some(Drag { part, ..d });
            }
            let new = self.clamped(Rect::new(x - d.dx, y - d.dy, old.w, old.h));
            if new != old {
                let w = self.windows[slot].as_mut().unwrap();
                let before = w.area();
                w.frame = new;
                let after = w.area();
                for r in [before, after] {
                    self.changed_from(self.level(d.id), r);
                }
            }
            return Action::None;
        }
        if self.editing {
            return self.edit_pointer(x, y, left, pressed, right_pressed);
        }
        if right_pressed {
            return self.right_press(x, y);
        }
        if !left {
            if let Some(w) = self.held.take().and_then(|id| self.get(id)).filter(|_| released) {
                let c = w.content();
                return Action::Release { id: w.id, x: x - c.x, y: y - c.y };
            }
        }
        if !pressed && !left && !right && !self.menu_open && self.popup.is_none() {
            let l = self.layout();
            if !l.takes(x, y) {
                if let Some(w) = self.content_at(x, y) {
                    let c = w.content();
                    return Action::Move { id: w.id, x: x - c.x, y: y - c.y };
                }
            }
        }
        if !pressed {
            if let Some(w) = self.held.and_then(|id| self.get(id)).filter(|w| w.shows()) {
                let c = w.content();
                if c.contains(x, y) {
                    return Action::DragTo { id: w.id, x: x - c.x, y: y - c.y };
                }
            }
            return Action::None;
        }
        self.press(x, y, now)
    }

    fn press(&mut self, x: i32, y: i32, now: u64) -> Action {
        if let Some(p) = self.popup {
            if let Some(i) = p.row_at(x, y) {
                return self.choose(p, p.choices()[i]);
            }
            if !p.rect.contains(x, y) {
                self.set_popup(None);
            }
            return Action::None;
        }
        let l = self.layout();
        if self.menu_open {
            let m = self.menu();
            if l.takes(x, y) && l.arcane.contains(x, y) {
                self.set_menu(false);
                return Action::None;
            }
            if m.0.contains(x, y) {
                return m.row_at(x, y).map_or(Action::None, |r| self.open_row(r));
            }
            self.set_menu(false);
            return Action::None;
        }
        if l.takes(x, y) {
            return self.press_taskbar(&l, x, y);
        }
        let hit = self.windows().filter(|w| w.shows() && w.frame.contains(x, y)).last().copied();
        if let Some(w) = hit {
            self.raise(w.id);
            let [min, max, close] = w.buttons();
            if close.contains(x, y) {
                return Action::Close(w.id);
            }
            if min.contains(x, y) {
                self.minimize(w.id);
                return Action::None;
            }
            if w.title_bar().contains(x, y) {
                let twice = self.title_click.0 == w.id && now.saturating_sub(self.title_click.1) < DOUBLE_MS;
                self.title_click = if twice { (0, 0) } else { (w.id, now) };
                if w.sizable && (twice || max.contains(x, y)) {
                    self.title_click = (0, 0);
                    return self.toggle_full(w.id);
                }
                self.drag = Some(Drag { id: w.id, dx: x - w.frame.x, dy: y - w.frame.y, from: w.frame, part: None });
                return Action::None;
            }
            let c = w.content();
            if c.contains(x, y) {
                self.held = Some(w.id);
                return Action::Click { id: w.id, x: x - c.x, y: y - c.y };
            }
            return Action::None;
        }
        Action::None
    }

    fn press_taskbar(&mut self, l: &Layout, x: i32, y: i32) -> Action {
        if l.arcane.contains(x, y) {
            self.set_menu(true);
            return Action::None;
        }
        if l.desks.contains(x, y) {
            return Action::Overview;
        }
        if l.show_desktop.is_some_and(|r| r.contains(x, y)) {
            self.minimize_all();
            return Action::None;
        }
        match self.launcher_at(l, x, y) {
            Some(i) => self.launch(self.slots().as_slice()[i]),
            None => Action::None,
        }
    }

    /// A launcher's left click: open the app, or show or hide its window.
    fn launch(&mut self, s: Slot) -> Action {
        let focused = self.focused();
        // One that is here, before one of another desktop.
        let top = self.slot_windows(s).filter(|w| !w.away).last().or_else(|| self.slot_windows(s).last()).map(|w| w.id);
        let has_focus = focused.is_some() && self.slot_windows(s).any(|w| Some(w.id) == focused);
        match (top, s) {
            (None, Slot::App(item)) => Action::Open(item),
            (None, _) => Action::None,
            (Some(_), _) if has_focus => {
                self.minimize(focused.unwrap());
                Action::None
            }
            (Some(id), _) => {
                self.raise(id);
                Action::None
            }
        }
    }

    fn right_press(&mut self, x: i32, y: i32) -> Action {
        if let Some(p) = self.popup {
            if !p.rect.contains(x, y) {
                self.set_popup(None);
            }
            return Action::None;
        }
        if self.menu_open {
            let m = self.menu();
            let item = match m.row_at(x, y) {
                Some(Row::App(i)) => Some(APPS[i].0),
                Some(Row::Listed(i)) => listed(i),
                _ => None,
            };
            if let Some(item) = item {
                let pin = if self.bar.is_pinned(item) { Choice::Unpin } else { Choice::Pin };
                let mut p = Popup::new(Target::MenuApp(item), &[Choice::Open, pin], None);
                p.rect = on_screen(Rect::new(x, y, p.rect.w, p.rect.h));
                self.set_popup(Some(p));
            }
            return Action::None;
        }
        let l = self.layout();
        if !l.takes(x, y) {
            return Action::None;
        }
        let mut p = match self.launcher_at(&l, x, y) {
            Some(i) => {
                let s = self.slots().as_slice()[i];
                let running = self.slot_windows(s).count() > 0;
                let mut c = [Choice::Open; 3];
                let mut n = 0;
                if let Slot::App(item) = s {
                    c[0] = Choice::OpenNew;
                    c[1] = if self.bar.is_pinned(item) { Choice::Unpin } else { Choice::Pin };
                    n = 2;
                }
                let sep = (running && n > 0).then_some(n);
                if running {
                    c[n] = Choice::Close;
                    n += 1;
                }
                if n == 0 {
                    return Action::None;
                }
                let mut p = Popup::new(Target::Slot(s), &c[..n], sep);
                p.rect = l.beside(l.launcher(i), p.rect.w, p.rect.h);
                p
            }
            None => {
                let mut p = Popup::new(Target::Bar, &[Choice::Edit, Choice::ShowDesktop], None);
                p.rect = l.beside(Rect::new(x, y, 0, 0), p.rect.w, p.rect.h);
                p
            }
        };
        p.hover = p.row_at(x, y);
        self.set_popup(Some(p));
        Action::None
    }

    /// A right-click menu's row was clicked.
    fn choose(&mut self, p: Popup, c: Choice) -> Action {
        self.set_popup(None);
        let item = match p.target {
            Target::Slot(Slot::App(item)) | Target::MenuApp(item) => Some(item),
            _ => None,
        };
        match (c, item) {
            (Choice::Open | Choice::OpenNew, Some(item)) => {
                self.set_menu(false);
                Action::Open(item)
            }
            (Choice::Pin, Some(item)) => {
                self.bar.pin(item);
                self.damage_bar();
                self.damage_menu();
                Action::TaskbarChanged
            }
            (Choice::Unpin, Some(item)) => {
                self.bar.unpin(item);
                self.hover_launcher = None;
                self.damage_bar();
                self.damage_menu();
                Action::TaskbarChanged
            }
            (Choice::Close, _) => match p.target {
                Target::Slot(s) => match self.slot_windows(s).last() {
                    Some(w) => Action::Close(w.id),
                    None => Action::None,
                },
                _ => Action::None,
            },
            (Choice::Edit, _) => {
                self.set_editing(true);
                Action::None
            }
            (Choice::ShowDesktop, _) => {
                self.minimize_all();
                Action::None
            }
            _ => Action::None,
        }
    }

    fn damage_menu(&mut self) {
        if self.menu_open {
            let m = self.menu().0;
            self.damage(m);
        }
    }

    /// The pointer in edit mode: the edit box, and dragging launchers.
    fn edit_pointer(&mut self, x: i32, y: i32, left: bool, pressed: bool, right_pressed: bool) -> Action {
        let l = self.layout();
        let pinned = self.bar.pinned().len();
        if right_pressed {
            if let Some(i) = self.launcher_at(&l, x, y).filter(|&i| i < pinned) {
                let item = self.bar.pinned()[i];
                self.bar.unpin(item);
                self.damage_bar();
                return Action::TaskbarChanged;
            }
            return Action::None;
        }
        if self.sliding {
            let size = self.edit_box().size_at(x);
            if size != self.bar.size {
                let mut c = self.bar;
                c.size = size;
                self.set_bar(c);
            }
            if !left {
                self.sliding = false;
                return Action::TaskbarChanged;
            }
            return Action::None;
        }
        if let Some(m) = self.moving {
            if !left {
                self.moving = None;
                self.damage_bar();
                return if m.moved { Action::TaskbarChanged } else { Action::None };
            }
            if let Some(to) = self.launcher_at(&l, x, y).filter(|&i| i < pinned && i != m.at) {
                self.bar.move_pinned(m.at, to);
                self.moving = Some(Moving { at: to, moved: true });
                self.damage_bar();
            }
            return Action::None;
        }
        if !pressed {
            return Action::None;
        }
        let e = self.edit_box();
        if e.0.contains(x, y) {
            return match e.control_at(x, y) {
                Some(Control::Done) => {
                    self.set_editing(false);
                    Action::None
                }
                Some(Control::More) => {
                    self.set_editing(false);
                    Action::Settings(crate::settings::Section::Taskbar)
                }
                None => Action::None,
                Some(Control::Size) => {
                    self.sliding = true;
                    self.edit_pointer(x, y, true, false, false)
                }
                Some(c) => {
                    let mut new = self.bar;
                    if !new.set(c) {
                        return Action::None;
                    }
                    self.set_bar(new);
                    Action::TaskbarChanged
                }
            };
        }
        if l.bar.contains(x, y) {
            if let Some(i) = self.launcher_at(&l, x, y).filter(|&i| i < pinned) {
                self.moving = Some(Moving { at: i, moved: false });
                self.damage_bar();
            }
            return Action::None;
        }
        self.set_editing(false);
        Action::None
    }

    /// The launcher being moved in edit mode.
    pub fn moving(&self) -> Option<usize> {
        self.moving.map(|m| m.at)
    }
}

/// `r` moved onto the screen.
fn on_screen(r: Rect) -> Rect {
    Rect::new(r.x.clamp(0, (w() - r.w).max(0)), r.y.clamp(0, (h() - r.h).max(0)), r.w, r.h)
}

#[cfg(test)]
pub(crate) mod tests;
