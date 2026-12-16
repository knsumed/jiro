//! The desktop: windows, which is on top, the jiro menu, the taskbar and
//! the desktop icons, and what a pointer move or click does to them. The
//! look is docs/mockups/desktop.html; drawing is in `draw`.
//!
//! Pure bookkeeping: the caller feeds pointer and time, takes the damaged
//! rectangle and redraws it, and acts on the returned `Action`.

pub mod draw;

use crate::gfx::Rect;

/// The screen size kiro starts with (QEMU's adapter), and the limits.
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

/// Set once at boot, before the desktop is made.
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
pub const TASKBAR_H: i32 = 36;
pub const MAX_WINDOWS: usize = 8;
pub const TITLE_MAX: usize = 24;
/// Title bar height, inside the 1-pixel border, and its bottom line.
pub const TITLE_H: i32 = 24;
pub const BUTTON: i32 = 16;
/// How much of a title bar always stays on screen.
pub const KEEP_VISIBLE: i32 = 24;
pub const DOUBLE_CLICK_MS: u64 = 400;

pub const MENU_W: i32 = 400;
pub const JIRO_BUTTON_W: i32 = 88;
pub const SHOW_DESKTOP_W: i32 = 10;
pub const CLOCK_W: i32 = 104;
pub const VOLUME_W: i32 = 28;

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
}

impl Window {
    /// Where the owner draws.
    pub fn content(&self) -> Rect {
        let f = self.frame;
        Rect::new(f.x + 1, f.y + TITLE_H + 2, f.w - 2, f.h - TITLE_H - 3)
    }

    pub fn title_bar(&self) -> Rect {
        Rect::new(self.frame.x + 1, self.frame.y + 1, self.frame.w - 2, TITLE_H)
    }

    /// Where the title text may go: after the dot, before the buttons.
    pub fn title_text(&self) -> Rect {
        let t = self.title_bar();
        let end = self.buttons()[0].x - 6;
        Rect::new(t.x + 22, t.y, (end - t.x - 22).max(0), TITLE_H)
    }

    /// Minimize, maximize, close, left to right.
    pub fn buttons(&self) -> [Rect; 3] {
        let close = Rect::new(self.frame.right() - 1 - 4 - BUTTON, self.frame.y + 1 + 4, BUTTON, BUTTON);
        let max = close.offset(-(BUTTON + 3), 0);
        let min = max.offset(-(BUTTON + 3), 0);
        [min, max, close]
    }

    /// The window with its shadow.
    pub fn area(&self) -> Rect {
        let f = self.frame;
        Rect::new(f.x, f.y, f.w + 6, f.h + 6)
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
}

impl Item {
    /// Not there yet: shown in grey, does nothing.
    pub fn later(self) -> bool {
        matches!(self, Item::Files | Item::Edit | Item::Browser | Item::Settings)
    }
}

pub const APPS: [(Item, &str, &str); 6] = [
    (Item::Files, "files", "later"),
    (Item::Jyu, "jyu", "jsh sessions"),
    (Item::Paint, "paint", "draw"),
    (Item::Edit, "edit", "later"),
    (Item::Browser, "browser", "later"),
    (Item::Settings, "settings", "later"),
];
pub const PLACES: [(Item, &str); 2] = [(Item::Home, "home"), (Item::System, "system")];
pub const ICONS: [(Item, &str); 3] = [(Item::Home, "home"), (Item::System, "system"), (Item::Jyu, "jyu")];

/// The menu's parts, top to bottom.
pub const MENU_HEADER_H: i32 = 64;
pub const APP_ROW_H: i32 = 32;
pub const PLACE_ROW_H: i32 = 30;
pub const LABEL_H: i32 = 22;
pub const MENU_FOOTER_H: i32 = 52;
const APPS_H: i32 = 10 + LABEL_H + APPS.len() as i32 * APP_ROW_H + 6;
const PLACES_H: i32 = 1 + 8 + LABEL_H + PLACES.len() as i32 * PLACE_ROW_H + 8;
pub const MENU_H: i32 = 1 + MENU_HEADER_H + 1 + APPS_H + PLACES_H + 1 + MENU_FOOTER_H;

pub fn menu_rect() -> Rect {
    Rect::new(0, h() - TASKBAR_H - MENU_H, MENU_W, MENU_H)
}

/// Rows of the menu that can be clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    App(usize),
    Place(usize),
    Restart,
    ShutDown,
}

pub fn app_row(i: usize) -> Rect {
    let m = menu_rect();
    Rect::new(m.x, m.y + 1 + MENU_HEADER_H + 1 + 10 + LABEL_H + i as i32 * APP_ROW_H, MENU_W - 1, APP_ROW_H)
}

pub fn place_row(i: usize) -> Rect {
    let m = menu_rect();
    let top = m.y + 1 + MENU_HEADER_H + 1 + APPS_H + 1 + 8 + LABEL_H;
    Rect::new(m.x, top + i as i32 * PLACE_ROW_H, MENU_W - 1, PLACE_ROW_H)
}

pub fn footer() -> Rect {
    let m = menu_rect();
    Rect::new(m.x, m.bottom() - MENU_FOOTER_H, MENU_W, MENU_FOOTER_H)
}

/// The two footer buttons: restart, shut down.
pub fn footer_buttons() -> [Rect; 2] {
    let f = footer();
    let y = f.y + 12;
    let shut = Rect::new(MENU_W - 16 - (12 + 12 + 8 + 9 * 8 + 12), y, 12 + 12 + 8 + 9 * 8 + 12, 28);
    let restart = Rect::new(shut.x - 8 - (12 + 12 + 8 + 7 * 8 + 12), y, 12 + 12 + 8 + 7 * 8 + 12, 28);
    [restart, shut]
}

pub fn row_rect(row: Row) -> Rect {
    match row {
        Row::App(i) => app_row(i),
        Row::Place(i) => place_row(i),
        Row::Restart => footer_buttons()[0],
        Row::ShutDown => footer_buttons()[1],
    }
}

fn menu_row_at(x: i32, y: i32) -> Option<Row> {
    let rows = (0..APPS.len()).map(Row::App).chain((0..PLACES.len()).map(Row::Place));
    rows.chain([Row::Restart, Row::ShutDown]).find(|&r| row_rect(r).contains(x, y))
}

pub fn taskbar() -> Rect {
    Rect::new(0, h() - TASKBAR_H, w(), TASKBAR_H)
}

pub fn jiro_button() -> Rect {
    Rect::new(0, h() - TASKBAR_H, JIRO_BUTTON_W, TASKBAR_H)
}

pub fn show_desktop_button() -> Rect {
    Rect::new(w() - SHOW_DESKTOP_W, h() - TASKBAR_H, SHOW_DESKTOP_W, TASKBAR_H)
}

pub fn clock_rect() -> Rect {
    Rect::new(w() - SHOW_DESKTOP_W - CLOCK_W, h() - TASKBAR_H, CLOCK_W, TASKBAR_H)
}

pub fn volume_rect() -> Rect {
    Rect::new(clock_rect().x - VOLUME_W - 16, h() - TASKBAR_H, VOLUME_W + 16, TASKBAR_H)
}

pub fn icon_rect(i: usize) -> Rect {
    Rect::new(18, 18 + i as i32 * 88, 84, 74)
}

/// Width of a window's taskbar button.
pub fn task_button_w(title: &str) -> i32 {
    10 + 14 + 8 + title.chars().count().min(TITLE_MAX) as i32 * 8 + 8 + 5 + 10
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// A left click in a window's content, at content coordinates.
    Click { id: u32, x: i32, y: i32 },
    /// A move while the button that clicked there stays down (drawing).
    DragTo { id: u32, x: i32, y: i32 },
    /// The close button: the owner decides (`remove` takes the window away).
    Close(u32),
    Open(Item),
    Restart,
    ShutDown,
}

#[derive(Clone, Copy)]
struct Drag {
    id: u32,
    dx: i32,
    dy: i32,
}

pub struct Desktop {
    windows: [Option<Window>; MAX_WINDOWS],
    /// Indices into `windows`, bottom to top.
    order: [usize; MAX_WINDOWS],
    count: usize,
    next_id: u32,
    pub menu_open: bool,
    pub hover: Option<Row>,
    pub selected_icon: Option<usize>,
    last_icon_click: Option<(usize, u64)>,
    drag: Option<Drag>,
    /// The window whose content the left button went down in.
    held: Option<u32>,
    left: bool,
    pub pointer: (i32, i32),
    damage: Rect,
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
            selected_icon: None,
            last_icon_click: None,
            drag: None,
            held: None,
            left: false,
            pointer: (w() / 2, h() / 2),
            damage: Rect::EMPTY,
        }
    }

    /// What needs drawing again since the last call.
    pub fn take_damage(&mut self) -> Rect {
        core::mem::replace(&mut self.damage, Rect::EMPTY)
    }

    pub fn damage(&mut self, r: Rect) {
        self.damage = self.damage.union(r.intersect(Rect::new(0, 0, w(), h())));
    }

    /// Opens a window whose content is `w` x `h`. `None` if 8 are open.
    pub fn add(&mut self, owner: Owner, kind: Kind, title: &str, w: i32, h: i32) -> Option<u32> {
        let slot = self.windows.iter().position(|w| w.is_none())?;
        let (fw, fh) = (w + 2, h + TITLE_H + 3);
        let k = self.count as i32;
        let (x, y) = match owner {
            Owner::Jyu => (300, 57),
            Owner::Task(_) => (160 + 32 * k, 90 + 32 * k),
        };
        let frame = Rect::new(x, y, fw, fh);
        let id = self.next_id;
        self.next_id += 1;
        self.windows[slot] = Some(Window { id, owner, kind, title: Title::new(title), frame, minimized: false });
        self.order[self.count] = slot;
        self.count += 1;
        let frame = self.clamped(slot, frame);
        self.windows[slot].as_mut().unwrap().frame = frame;
        self.damage(self.windows[slot].unwrap().area());
        self.damage(taskbar());
        Some(id)
    }

    /// Like `add`, but the new window goes just below the top one, so it
    /// does not take the keys (a program the user did not just start).
    pub fn add_behind(&mut self, owner: Owner, kind: Kind, title: &str, w: i32, h: i32) -> Option<u32> {
        let id = self.add(owner, kind, title, w, h)?;
        if self.count > 1 {
            self.order.swap(self.count - 1, self.count - 2);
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
        self.damage(self.windows[slot].unwrap().area());
        self.damage(taskbar());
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
    }

    /// The windows, bottom to top.
    pub fn windows(&self) -> impl Iterator<Item = &Window> + '_ {
        self.order[..self.count].iter().map(move |&s| self.windows[s].as_ref().unwrap())
    }

    /// The window that gets the keys: the top one that is not minimized.
    pub fn focused(&self) -> Option<u32> {
        self.windows().filter(|w| !w.minimized).last().map(|w| w.id)
    }

    /// Shows `id` on top of the others.
    pub fn raise(&mut self, id: u32) {
        let Some(slot) = self.slot(id) else { return };
        let at = self.order[..self.count].iter().position(|&s| s == slot).unwrap();
        let was_top = at + 1 == self.count;
        let w = self.windows[slot].as_mut().unwrap();
        if was_top && !w.minimized {
            return;
        }
        w.minimized = false;
        self.order.copy_within(at + 1..self.count, at);
        self.order[self.count - 1] = slot;
        self.damage(self.windows[slot].unwrap().area());
        self.damage(taskbar());
    }

    pub fn minimize(&mut self, id: u32) {
        if let Some(slot) = self.slot(id) {
            let w = self.windows[slot].as_mut().unwrap();
            w.minimized = true;
            let area = w.area();
            self.damage(area);
            self.damage(taskbar());
        }
    }

    /// Something in `id`'s content changed.
    pub fn content_changed(&mut self, id: u32, r: Rect) {
        if let Some(w) = self.get(id) {
            if !w.minimized {
                let c = w.content();
                self.damage(r.offset(c.x, c.y).intersect(c));
            }
        }
    }

    /// The window frame at `frame`, moved so that enough of its title bar
    /// stays on screen to grab it again.
    fn clamped(&self, slot: usize, frame: Rect) -> Rect {
        let _ = slot;
        let x = frame.x.clamp(KEEP_VISIBLE - frame.w, w() - KEEP_VISIBLE);
        let y = frame.y.clamp(0, h() - TASKBAR_H - TITLE_H - 2);
        Rect::new(x, y, frame.w, frame.h)
    }

    /// The taskbar buttons of the windows, in the order they were opened.
    /// When they do not all fit before the volume, each gets the same share.
    pub fn task_buttons(&self) -> impl Iterator<Item = (Rect, &Window)> + '_ {
        let start = JIRO_BUTTON_W + 6;
        let room = volume_rect().x - 4 - start;
        let want: i32 = self.windows.iter().flatten().map(|w| task_button_w(w.title.as_str()) + 4).sum();
        let n = self.windows.iter().flatten().count().max(1) as i32;
        let share = if want > room { Some(room / n - 4) } else { None };
        let mut x = start;
        self.windows.iter().flatten().map(move |w| {
            let bw = share.unwrap_or_else(|| task_button_w(w.title.as_str()));
            let r = Rect::new(x, h() - TASKBAR_H + 5, bw, 26);
            x += bw + 4;
            (r, w)
        })
    }

    fn set_menu(&mut self, open: bool) {
        if self.menu_open != open {
            self.menu_open = open;
            self.hover = None;
            let m = menu_rect();
            self.damage(Rect::new(m.x, m.y - 6, m.w + 6, m.h + 6));
            self.damage(jiro_button());
        }
    }

    /// The pointer is at `x, y` (clamped to the screen) with the left
    /// button `left` (down or up), at `now` ms.
    pub fn pointer(&mut self, x: i32, y: i32, left: bool, now: u64) -> Action {
        let (x, y) = (x.clamp(0, w() - 1), y.clamp(0, h() - 1));
        self.pointer = (x, y);
        let pressed = left && !self.left;
        self.left = left;
        if let Some(d) = self.drag {
            if !left {
                self.drag = None;
                return Action::None;
            }
            let slot = self.slot(d.id).unwrap();
            let old = self.windows[slot].unwrap().frame;
            let new = self.clamped(slot, Rect::new(x - d.dx, y - d.dy, old.w, old.h));
            if new != old {
                let w = self.windows[slot].as_mut().unwrap();
                let before = w.area();
                w.frame = new;
                let after = w.area();
                self.damage(before);
                self.damage(after);
            }
            return Action::None;
        }
        if self.menu_open {
            let hover = menu_row_at(x, y);
            if hover != self.hover {
                for r in [self.hover, hover].into_iter().flatten() {
                    self.damage(row_rect(r));
                }
                self.hover = hover;
            }
        }
        if !left {
            self.held = None;
        }
        if !pressed {
            if let Some(w) = self.held.and_then(|id| self.get(id)).filter(|w| !w.minimized) {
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
        if self.menu_open {
            if jiro_button().contains(x, y) {
                self.set_menu(false);
                return Action::None;
            }
            if menu_rect().contains(x, y) {
                let action = match menu_row_at(x, y) {
                    Some(Row::App(i)) if !APPS[i].0.later() => Action::Open(APPS[i].0),
                    Some(Row::Place(i)) => Action::Open(PLACES[i].0),
                    Some(Row::Restart) => Action::Restart,
                    Some(Row::ShutDown) => Action::ShutDown,
                    _ => return Action::None,
                };
                self.set_menu(false);
                return action;
            }
            self.set_menu(false);
            return Action::None;
        }
        if taskbar().contains(x, y) {
            return self.press_taskbar(x, y);
        }
        let hit = self.windows().filter(|w| !w.minimized && w.frame.contains(x, y)).last().copied();
        if let Some(w) = hit {
            self.select_icon(None);
            self.raise(w.id);
            let [min, _max, close] = w.buttons();
            if close.contains(x, y) {
                return Action::Close(w.id);
            }
            if min.contains(x, y) {
                self.minimize(w.id);
                return Action::None;
            }
            if w.title_bar().contains(x, y) {
                self.drag = Some(Drag { id: w.id, dx: x - w.frame.x, dy: y - w.frame.y });
                return Action::None;
            }
            let c = w.content();
            if c.contains(x, y) {
                self.held = Some(w.id);
                return Action::Click { id: w.id, x: x - c.x, y: y - c.y };
            }
            return Action::None;
        }
        match (0..ICONS.len()).find(|&i| icon_rect(i).contains(x, y)) {
            Some(i) => {
                let double = matches!(self.last_icon_click, Some((j, t)) if j == i && now.saturating_sub(t) <= DOUBLE_CLICK_MS);
                self.select_icon(Some(i));
                if double {
                    self.last_icon_click = None;
                    return Action::Open(ICONS[i].0);
                }
                self.last_icon_click = Some((i, now));
                Action::None
            }
            None => {
                self.select_icon(None);
                Action::None
            }
        }
    }

    fn select_icon(&mut self, icon: Option<usize>) {
        if self.selected_icon != icon {
            for i in [self.selected_icon, icon].into_iter().flatten() {
                self.damage(icon_rect(i));
            }
            self.selected_icon = icon;
        }
    }

    fn press_taskbar(&mut self, x: i32, y: i32) -> Action {
        if jiro_button().contains(x, y) {
            self.set_menu(true);
            return Action::None;
        }
        if show_desktop_button().contains(x, y) {
            let ids: [Option<u32>; MAX_WINDOWS] = core::array::from_fn(|i| self.windows[i].map(|w| w.id));
            for id in ids.into_iter().flatten() {
                self.minimize(id);
            }
            return Action::None;
        }
        let hit = self.task_buttons().find(|(r, _)| r.contains(x, y)).map(|(_, w)| (w.id, w.minimized));
        if let Some((id, minimized)) = hit {
            if !minimized && self.focused() == Some(id) {
                self.minimize(id);
            } else {
                self.raise(id);
            }
        }
        Action::None
    }
}

#[cfg(test)]
mod tests;
