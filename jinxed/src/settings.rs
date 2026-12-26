//! The settings window of docs/mockups/settings.html: a list of sections
//! on the left, the chosen one on the right. jinxed draws it (`draw`) and
//! hands it the clicks; what a click changes comes back as an `Effect` for
//! jinxed to apply and save.

use crate::bt::host::{self, Order, Question, Status};
use crate::appearance::{Look, Wall, ACCENTS, FRONTS, WALLS};
use crate::clock::DateTime;
use crate::gfx::{Color, Rect};
use crate::keyboard::Key;
use crate::keymap::{Layout, LAYOUTS};
use crate::mouse::gestures::Taste;
use crate::printers::Printer;
use crate::sleep::{self, Sleep};
use crate::region::{Region, LANGUAGES, ZONES};
use crate::wifi::known::Network;
use crate::taskbar::{self, Config, Edge, Visibility, EDGES, MAX_SIZE, MIN_SIZE, VISIBILITIES};

pub mod draw;
pub mod password;
pub mod wifi;
#[cfg(test)]
mod tests;

/// The window's content.
pub const W: i32 = 900;
pub const H: i32 = 594;
pub const SIDE_W: i32 = 208;
pub const STATUS_H: i32 = 20;
pub const MAIN_H: i32 = H - STATUS_H;
/// The pane: left, top and right edges, the labels' column and the
/// controls' column.
pub const PX: i32 = SIDE_W + 28;
pub const PY: i32 = 20;
pub const PR: i32 = W - 28;
pub const CX: i32 = PX + 128;
pub const FOOT_Y: i32 = MAIN_H - 52;
pub const SIDE_ROW_Y: i32 = 40;
pub const SIDE_ROW_H: i32 = 32;
/// Where a page's first row starts.
pub const ROWS_Y: i32 = PY + 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Taskbar,
    Display,
    Sound,
    Bluetooth,
    WiFi,
    Drivers,
    Account,
    Keyboard,
    DateTime,
    Power,
    Services,
    About,
    Network,
    Privacy,
    Printers,
}

/// (section, name, what it is about).
pub const SECTIONS: [(Section, &str, &str); 16] = [
    (Section::Appearance, "appearance", "how arcane looks"),
    (Section::Taskbar, "taskbar", "where it sits and what it shows"),
    (Section::Display, "display", "the screen"),
    (Section::Sound, "sound", "what you hear"),
    (Section::Bluetooth, "bluetooth", "wireless devices nearby"),
    (Section::WiFi, "wi-fi", "wireless networks"),
    (Section::Drivers, "drivers", "how jinxed talks to your hardware"),
    (Section::Account, "account", "who uses this arcane"),
    (Section::Keyboard, "keyboard & mouse", "what the keys type"),
    (Section::DateTime, "date & time", "the clock and the time zone"),
    (Section::Power, "power", "restart, turn off, the battery"),
    (Section::Services, "services", "what hajime runs"),
    (Section::About, "about", "this arcane"),
    (Section::Network, "network", "who can reach this arcane"),
    (Section::Privacy, "privacy", "who can see through the camera"),
    (Section::Printers, "printers", "of the network: no driver is needed"),
];

pub const MAX_PICTURES: usize = 6;
pub const NAME_MAX: usize = 40;
pub const MAX_SERVICES: usize = 8;
/// The longest address typed: `printers::Printer` cuts none.
pub const ADDRESS: usize = 120;
pub const MAX_DRIVERS: usize = 10;

/// A short name kept by value (a file or a service).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; NAME_MAX],
    len: usize,
}

impl Default for Name {
    fn default() -> Name {
        Name::EMPTY
    }
}

impl Name {
    pub const EMPTY: Name = Name { bytes: [0; NAME_MAX], len: 0 };

    pub fn new(s: &str) -> Name {
        let mut n = Name::EMPTY;
        // Whole characters only.
        let mut end = s.len().min(NAME_MAX);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        n.bytes[..end].copy_from_slice(&s.as_bytes()[..end]);
        n.len = end;
        n
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// A service as the services page lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: Name,
    pub running: bool,
    pub at_boot: bool,
    /// "running", "stopped", "failed"…
    pub state: &'static str,
}

pub const MAX_OPEN: usize = 8;

/// A port the firewall lets others in to, and the program ("": any).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    pub port: u16,
    pub to: Name,
}

/// A row of the drivers page: device, driver, in use.
pub type Driver = (&'static str, &'static str, bool);

/// What jinxed knows about the machine and the system, for the pages.
#[derive(Clone, Copy)]
pub struct Facts<'a> {
    pub screen: (i32, i32),
    /// The screen's driver: "GOP framebuffer", "Bochs display"…
    pub display: &'static str,
    /// The sizes the screen can be given, smallest first; none if only the
    /// firmware could choose.
    pub modes: &'a [(u16, u16)],
    /// The monitor's name, and how often it draws (Hz); "" and 0 if it does
    /// not say.
    pub monitor: &'a str,
    pub hz: u32,
    pub uefi: bool,
    pub drivers: &'a [Driver],
    pub sound: Option<&'static str>,
    pub user: &'a str,
    pub cpu: &'a str,
    pub memory_used: u64,
    pub memory_total: u64,
    pub disk: &'a str,
    /// What the disk says of its health; "" if it does not.
    pub health: &'a str,
    pub disk_used: u64,
    pub disk_total: u64,
    pub uptime_ms: u64,
    pub power: crate::acpi::devices::State,
    /// The machine has suspend to RAM; and its screen comes back after it.
    pub suspend: (bool, bool),
}

/// The settings as they are now, which the pages show.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub look: &'a Look,
    pub bar: &'a Config,
    pub region: Region,
    pub volume: u8,
    pub muted: bool,
    /// Local time.
    pub now: DateTime,
    /// The clock from the network: on, and what came of it.
    pub clock: (bool, &'static str),
    /// The firewall: on, the first of what it lets in (`MAX_OPEN`), and how
    /// much it lets in.
    pub wall: bool,
    pub open: &'a [Open],
    pub n_open: usize,
    /// The printers: the first `chosen` are kept, and the first of all prints;
    /// the others answered. `asking`: more may.
    pub printers: &'a [Printer],
    pub chosen: usize,
    pub asking: bool,
    /// The programs that may use the camera, the first of them.
    pub seers: &'a [Name],
    pub pictures: &'a [Name],
    pub services: &'a [Service],
    pub air: wifi::Air<'a>,
    pub facts: &'a Facts<'a>,
    pub sleep: Sleep,
    /// None with no touchpad.
    pub touchpad: Option<Taste>,
    /// None with no adapter.
    pub bluetooth: Option<&'a host::View>,
    /// Why the last change did not happen ("not a picture arcane can read").
    pub note: Option<&'static str>,
}

/// What a click asks jinxed to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Only the window changes.
    Redraw,
    Look(Look),
    /// The picture `n` of `View::pictures` as the wallpaper.
    Picture(usize),
    Bar(Config),
    Volume(u8),
    Mute(bool),
    /// The screen at this size.
    Screen(i32, i32),
    TestSound,
    Region(Region),
    /// The clock from the network, on or off.
    Clock(bool),
    Sleep(Sleep),
    Touchpad(Taste),
    Suspend,
    /// The firewall, on or off.
    Wall(bool),
    /// It lets nobody in by `View::open[i]` any more.
    Forbid(usize),
    /// `View::seers[i]` may not use the camera any more.
    Blind(usize),
    Printer(Printing),
    /// Wi-Fi, on or off.
    Air(bool),
    Join(Network),
    Leave,
    Forget(crate::wifi::Name),
    Restart,
    ShutDown,
    Start(Name),
    Stop(Name),
    Bluetooth(Order),
}

/// Something on a page that can be clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Section(usize),
    Accent(usize),
    Wall(usize),
    /// Glass (0) or classic (1).
    Style(usize),
    /// The login's picture: `FRONTS[i]`.
    Front(usize),
    Picture(usize),
    Edge(usize),
    Size,
    Visibility(usize),
    Align(bool),
    Widget(usize),
    Corners(bool),
    Up(usize),
    Down(usize),
    Unpin(usize),
    Reset,
    Mode(i32),
    Screen,
    Volume,
    Mute,
    Test,
    Layout(i32),
    Language(i32),
    Zone(i32),
    Clock,
    /// The lid, the power button, idle on battery, idle on mains.
    Sleep(usize, i32),
    /// The touchpad: how fast, tapping (0) and which way it scrolls (1).
    Speed(u8),
    Touch(usize),
    Suspend,
    Firewall,
    Forbid(usize),
    Blind(usize),
    Printer(Printing),
    Air,
    /// Row `i` of the networks.
    Near(usize),
    Hidden,
    /// The network's name, or else its password.
    Field(bool),
    Join,
    Forget,
    Restart,
    ShutDown,
    Service(usize),
    Bluetooth(Order),
}

/// What the printers' page asks for; `View::printers[i]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Printing {
    Search,
    Add(usize),
    /// It is the one that prints.
    Use(usize),
    Remove(usize),
    /// The address typed (`Settings::address`).
    Typed,
    Test,
}

pub struct Settings {
    pub section: Section,
    /// A slider held down: `Hit::Size` or `Hit::Volume`.
    sliding: Option<Hit>,
    /// The resolution chosen on the page, until it is used.
    mode: Option<(u16, u16)>,
    pub password: password::Password,
    pub wifi: wifi::Form,
    /// A printer's address, as it is typed.
    pub address: wifi::Line<ADDRESS>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

impl Settings {
    pub const fn new() -> Settings {
        Settings { section: Section::Appearance, sliding: None, mode: None, password: password::Password::new(), wifi: wifi::Form::new(), address: wifi::Line::EMPTY }
    }

    pub fn open(&mut self, s: Section) {
        self.section = s;
        self.sliding = None;
        self.mode = None;
        // Nothing half typed stays.
        self.password.done("");
        self.wifi.clear();
        self.address.clear();
    }

    /// A key for the printer's address.
    pub fn address_key(&mut self, k: Key) -> Effect {
        match k {
            Key::Enter if !self.address.get().is_empty() => return Effect::Printer(Printing::Typed),
            Key::Escape => self.address.clear(),
            Key::Backspace => self.address.back(),
            Key::Char(c) if c.is_ascii_graphic() => self.address.put(c),
            _ => return Effect::None,
        }
        Effect::Redraw
    }

    /// The resolution the page shows: the one chosen, or the screen's.
    pub fn mode(&self, f: &Facts) -> (u16, u16) {
        self.mode.filter(|m| f.modes.contains(m)).unwrap_or((f.screen.0 as u16, f.screen.1 as u16))
    }

    /// A left click at `(x, y)` in the window's content.
    pub fn click(&mut self, v: &View, x: i32, y: i32) -> Effect {
        self.sliding = None;
        let Some(hit) = hit_at(self.section, &self.wifi, v, x, y) else { return Effect::None };
        if matches!(hit, Hit::Size | Hit::Volume) {
            self.sliding = Some(hit);
        }
        self.apply(v, hit, x)
    }

    /// The pointer moved with the button down (a slider follows it).
    pub fn drag(&mut self, v: &View, x: i32) -> Effect {
        match self.sliding {
            Some(h) => self.apply(v, h, x),
            None => Effect::None,
        }
    }

    pub fn release(&mut self) {
        self.sliding = None;
    }

    fn apply(&mut self, v: &View, hit: Hit, x: i32) -> Effect {
        let mut bar = *v.bar;
        let mut look = *v.look;
        let mut region = v.region;
        let bar_if = |changed: bool, bar: Config| if changed { Effect::Bar(bar) } else { Effect::None };
        match hit {
            Hit::Section(i) => {
                self.open(SECTIONS[i].0);
                Effect::Redraw
            }
            Hit::Accent(i) => {
                look.accent = ACCENTS[i].0;
                if look == *v.look { Effect::None } else { Effect::Look(look) }
            }
            // The picture chosen before, or else the first one found.
            Hit::Wall(i) if WALLS[i].0 == Wall::Picture => {
                if look.wall == Wall::Picture {
                    Effect::None
                } else if !look.picture().is_empty() {
                    look.wall = Wall::Picture;
                    Effect::Look(look)
                } else if v.pictures.is_empty() {
                    Effect::None
                } else {
                    Effect::Picture(0)
                }
            }
            Hit::Style(i) => {
                look.glass = i == 0;
                if look == *v.look { Effect::None } else { Effect::Look(look) }
            }
            Hit::Wall(i) => {
                look.wall = WALLS[i].0;
                if look == *v.look { Effect::None } else { Effect::Look(look) }
            }
            Hit::Front(i) => {
                look.login = FRONTS[i].0;
                if look == *v.look { Effect::None } else { Effect::Look(look) }
            }
            Hit::Picture(i) => Effect::Picture(i),
            Hit::Edge(i) => bar_if(bar.set(taskbar::Control::Edge(EDGES[i].0)), bar),
            Hit::Size => {
                let t = size_track();
                let k = (x - t.x).clamp(0, t.w);
                bar.size = MIN_SIZE + (k * (MAX_SIZE - MIN_SIZE) + t.w / 2) / t.w;
                bar_if(bar != *v.bar, bar)
            }
            Hit::Visibility(i) => bar_if(bar.set(taskbar::Control::Visibility(VISIBILITIES[i].0)), bar),
            Hit::Align(centred) => bar_if(bar.set(taskbar::Control::Centred(centred)), bar),
            Hit::Widget(i) => bar_if(bar.set(taskbar::WIDGETS[i].0), bar),
            Hit::Corners(rounded) => bar_if(bar.set(taskbar::Control::Rounded(rounded)), bar),
            Hit::Up(i) => {
                bar.move_pinned(i, i.wrapping_sub(1));
                bar_if(bar != *v.bar, bar)
            }
            Hit::Down(i) => {
                bar.move_pinned(i, i + 1);
                bar_if(bar != *v.bar, bar)
            }
            Hit::Unpin(i) => {
                let item = v.bar.pinned()[i];
                bar_if(bar.unpin(item), bar)
            }
            Hit::Reset => bar_if(Config::new() != *v.bar, Config::new()),
            Hit::Mode(by) => {
                let f = v.facts;
                let now = self.mode(f);
                let i = f.modes.iter().position(|m| *m == now).unwrap_or(0) as i32;
                self.mode = f.modes.get((i + by).rem_euclid(f.modes.len().max(1) as i32) as usize).copied();
                Effect::Redraw
            }
            Hit::Screen => {
                let (w, h) = self.mode(v.facts);
                self.mode = None;
                if (w as i32, h as i32) == v.facts.screen { Effect::None } else { Effect::Screen(w as i32, h as i32) }
            }
            Hit::Volume => {
                let t = volume_track();
                let k = (x - t.x).clamp(0, t.w);
                let vol = ((k * 100 + t.w / 2) / t.w) as u8;
                if vol == v.volume && !v.muted { Effect::None } else { Effect::Volume(vol) }
            }
            Hit::Mute => Effect::Mute(!v.muted),
            Hit::Test => Effect::TestSound,
            Hit::Layout(by) => {
                let i = LAYOUTS.iter().position(|l| l.0 == region.keyboard).unwrap_or(0) as i32;
                region.keyboard = LAYOUTS[(i + by).rem_euclid(LAYOUTS.len() as i32) as usize].0;
                Effect::Region(region)
            }
            Hit::Language(by) => {
                // Only those arcane speaks.
                let spoken = LANGUAGES.iter().filter(|l| l.3).count() as i32;
                region.language = (region.language as i32 + by).rem_euclid(spoken) as usize;
                Effect::Region(region)
            }
            Hit::Zone(by) => {
                region.zone = (region.zone as i32 + by).rem_euclid(ZONES.len() as i32) as usize;
                Effect::Region(region)
            }
            Hit::Clock => Effect::Clock(!v.clock.0),
            Hit::Sleep(i, by) => {
                let mut s = v.sleep;
                match i {
                    0 => s.lid = !s.lid,
                    1 => s.button = !s.button,
                    2 => s.battery = sleep::next(s.battery, by),
                    _ => s.mains = sleep::next(s.mains, by),
                }
                Effect::Sleep(s)
            }
            Hit::Speed(_) | Hit::Touch(_) => {
                let Some(mut t) = v.touchpad else { return Effect::None };
                match hit {
                    Hit::Speed(n) => t.speed = n,
                    Hit::Touch(0) => t.tap = !t.tap,
                    _ => t.natural = !t.natural,
                }
                Effect::Touchpad(t)
            }
            Hit::Suspend => Effect::Suspend,
            Hit::Firewall => Effect::Wall(!v.wall),
            Hit::Forbid(i) => Effect::Forbid(i),
            Hit::Blind(i) => Effect::Blind(i),
            Hit::Printer(p) => Effect::Printer(p),
            Hit::Bluetooth(o) => Effect::Bluetooth(o),
            Hit::Air => Effect::Air(!v.air.on),
            Hit::Near(i) => {
                self.wifi.choose(v.air.near.get(i).map(|n| wifi::Chosen::Near(*n)));
                Effect::Redraw
            }
            Hit::Hidden => {
                self.wifi.choose(Some(wifi::Chosen::Hidden));
                Effect::Redraw
            }
            Hit::Field(name) => {
                self.wifi.at_name = name;
                Effect::Redraw
            }
            Hit::Join if self.wifi.now(v.air.near).is_some_and(|n| n.used) => Effect::Leave,
            Hit::Join => self.wifi.join(),
            Hit::Forget => match self.wifi.now(v.air.near) {
                Some(n) => {
                    self.wifi.clear();
                    Effect::Forget(n.name)
                }
                None => Effect::None,
            },
            Hit::Restart => Effect::Restart,
            Hit::ShutDown => Effect::ShutDown,
            Hit::Service(i) => match v.services[i] {
                s if s.running => Effect::Stop(s.name),
                s => Effect::Start(s.name),
            },
        }
    }
}

/// Row `i` of the list of sections.
pub fn side_row(i: usize) -> Rect {
    Rect::new(0, SIDE_ROW_Y + i as i32 * SIDE_ROW_H, SIDE_W, SIDE_ROW_H)
}

/// A page row's top: rows of `h` pixels from `ROWS_Y`, by their heights.
pub fn row_y(heights: &[i32], i: usize) -> i32 {
    ROWS_Y + heights.iter().take(i).sum::<i32>()
}

/// The appearance page's rows: accent, wallpaper, login picture, pictures,
/// text.
pub const APPEARANCE_ROWS: [i32; 5] = [56, 84, 44, 112, 56];

pub fn accent_swatch(i: usize) -> Rect {
    Rect::new(CX + i as i32 * 34, row_y(&APPEARANCE_ROWS, 0) + 14, 24, 24)
}

pub const THUMB_W: i32 = 58;
pub const THUMB_H: i32 = 36;

pub fn wall_thumb(i: usize) -> Rect {
    Rect::new(CX + i as i32 * (THUMB_W + 5), row_y(&APPEARANCE_ROWS, 1) + 14, THUMB_W, THUMB_H)
}

/// The login picture's choices.
pub fn front_seg(i: usize) -> Rect {
    Rect::new(CX + i as i32 * 104, row_y(&APPEARANCE_ROWS, 2) + 8, 104, SEG_H)
}

/// Glass, classic.
pub fn style_seg(i: usize) -> Rect {
    Rect::new(CX + i as i32 * 76, row_y(&APPEARANCE_ROWS, 4) + 12, 76, SEG_H)
}

/// The user's picture `i`, in two columns.
pub fn picture_row(i: usize) -> Rect {
    let col = (i % 2) as i32;
    let row = (i / 2) as i32;
    Rect::new(CX + col * 254, row_y(&APPEARANCE_ROWS, 3) + 30 + row * 26, 246, 24)
}

/// The taskbar page's rows: position, height, visibility, launchers,
/// widgets, corners, pinned.
pub const TASKBAR_ROWS: [i32; 7] = [40, 40, 68, 40, 40, 40, 160];
pub const SEG_W: i32 = 84;
pub const SEG_H: i32 = 26;

fn seg(row: usize, i: usize, w: i32) -> Rect {
    Rect::new(CX + i as i32 * w, row_y(&TASKBAR_ROWS, row) + 6, w, SEG_H)
}

pub fn edge_seg(i: usize) -> Rect {
    seg(0, i, SEG_W)
}

pub fn size_track() -> Rect {
    Rect::new(CX, row_y(&TASKBAR_ROWS, 1) + 13, 260, 12)
}

pub fn visibility_row(i: usize) -> Rect {
    Rect::new(CX, row_y(&TASKBAR_ROWS, 2) + 6 + i as i32 * 20, 150, 18)
}

pub fn align_seg(centred: bool) -> Rect {
    seg(3, centred as usize, SEG_W)
}

pub fn widget_check(i: usize) -> Rect {
    const X: [i32; 4] = [0, 136, 224, 304];
    const W: [i32; 4] = [116, 68, 60, 116];
    Rect::new(CX + X[i], row_y(&TASKBAR_ROWS, 4) + 10, W[i], 18)
}

pub fn corners_seg(rounded: bool) -> Rect {
    seg(5, rounded as usize, SEG_W)
}

pub const PIN_HEAD: i32 = 24;
pub const PIN_ROW: i32 = 22;
/// shortcut: the rest are moved and unpinned on the taskbar itself (edit
/// mode), until the page scrolls.
pub const PINS_SHOWN: usize = 6;

/// The pinned table, and its row `i`.
pub fn pin_table(n: usize) -> Rect {
    Rect::new(CX, row_y(&TASKBAR_ROWS, 6) + 4, PR - CX, PIN_HEAD + n as i32 * PIN_ROW + 1)
}

pub fn pin_row(i: usize) -> Rect {
    let t = pin_table(0);
    Rect::new(t.x, t.y + PIN_HEAD + i as i32 * PIN_ROW, t.w, PIN_ROW)
}

/// Up, down and unpin on pinned row `i` (k: 0, 1, 2).
pub fn pin_button(i: usize, k: i32) -> Rect {
    let r = pin_row(i);
    Rect::new(r.right() - 3 * 22 - 4 + k * 22, r.y + 2, 18, 18)
}

/// The footer's button, right-aligned, `w` wide.
pub fn foot_button(w: i32) -> Rect {
    Rect::new(PR - w, FOOT_Y + 12, w, 28)
}

pub const RESET_W: i32 = 136;

pub fn volume_track() -> Rect {
    Rect::new(CX, ROWS_Y + 40 + 13, 260, 12)
}

pub fn mute_toggle() -> Rect {
    Rect::new(CX, ROWS_Y + 80 + 10, 36, 18)
}

pub fn test_button() -> Rect {
    Rect::new(CX, ROWS_Y + 120 + 6, 160, 28)
}

/// The account page's password field.
pub fn password_field() -> Rect {
    Rect::new(CX, ROWS_Y + 72 + 6, 300, 28)
}

/// A "< value >" selector at the top row `row` of a page.
pub fn selector(row: i32) -> Rect {
    Rect::new(CX, ROWS_Y + row * 44 + 6, 300, 28)
}

/// The display page's resolution, and the button that uses it.
pub fn mode_selector() -> Rect {
    Rect::new(CX, ROWS_Y + 130, 200, 26)
}

pub fn mode_button() -> Rect {
    Rect::new(CX + 212, ROWS_Y + 129, 110, 28)
}

pub fn clock_toggle() -> Rect {
    Rect::new(CX, ROWS_Y + 88 + 10, 36, 18)
}

/// The touchpad's rows, below the two selectors.
pub fn speed_seg(i: usize) -> Rect {
    Rect::new(CX + i as i32 * 76, ROWS_Y + 88 + 6, 76, SEG_H)
}

pub fn touch_toggle(i: usize) -> Rect {
    Rect::new(CX, ROWS_Y + (i as i32 + 3) * 44 + 10, 36, 18)
}

pub const ARROW_W: i32 = 30;

pub fn power_button(i: i32) -> Rect {
    Rect::new(CX + i * 150, ROWS_Y + 6, 136, 32)
}

pub fn service_row(i: usize) -> Rect {
    Rect::new(PX, ROWS_Y + 26 + i as i32 * 30, PR - PX, 30)
}

pub fn service_button(i: usize) -> Rect {
    let r = service_row(i);
    Rect::new(r.right() - 76, r.y + 3, 68, 24)
}

/// Left of a printer's other button.
pub fn use_button(i: usize) -> Rect {
    service_button(i).offset(-76, 0)
}

pub fn address_field() -> Rect {
    Rect::new(CX, ROWS_Y + 26 + 30 * MAX_SERVICES as i32 + 12, 300, 26)
}

/// Add the address typed; search again; print a test page.
pub fn printer_button(i: usize) -> Rect {
    let f = address_field();
    match i {
        0 => Rect::new(f.right() + 12, f.y, 92, 26),
        _ => Rect::new(CX + (i as i32 - 1) * 192, f.bottom() + 10, 180, 26),
    }
}

pub fn wall_toggle() -> Rect {
    Rect::new(CX, ROWS_Y + 10, 36, 18)
}

/// The firewall's list is under its switch.
const OPEN_Y: i32 = 52;

pub fn open_row(i: usize) -> Rect {
    service_row(i).offset(0, OPEN_Y)
}

pub fn open_button(i: usize) -> Rect {
    let r = open_row(i);
    Rect::new(r.right() - 96, r.y + 3, 88, 24)
}

pub fn bluetooth_toggle() -> Rect {
    Rect::new(CX, ROWS_Y + 10, 36, 18)
}

/// Yes (0) and no (1), below a question.
pub fn bluetooth_answer(i: usize) -> Rect {
    Rect::new(PX + i as i32 * 92, ROWS_Y + 86, 84, 26)
}

/// shortcut: the nearest devices past the first ones are paired from jsh
/// only, until the page scrolls.
pub const BLUETOOTH_ROWS: usize = 11;

pub fn bluetooth_row(i: usize) -> Rect {
    Rect::new(PX, ROWS_Y + 145 + i as i32 * 26, PR - PX, 26)
}

/// Its buttons: pair, connect or disconnect (0), and forget (1).
pub fn bluetooth_button(i: usize, k: usize) -> Rect {
    let r = bluetooth_row(i);
    if k == 0 { Rect::new(r.right() - 192, r.y + 2, 96, 22) } else { Rect::new(r.right() - 90, r.y + 2, 84, 22) }
}

pub const SEARCH_W: i32 = 96;

/// What a device's first button does: its name, and the order.
pub fn bluetooth_order(d: &host::Device) -> (&'static str, Order) {
    match d.status {
        Status::Found => (lang::key!("pair"), Order::Pair(d.id)),
        Status::Pairing => (lang::key!("cancel"), Order::Answer(false)),
        Status::Paired => (lang::key!("connect"), Order::Connect(d.id)),
        Status::Connecting | Status::Connected => (lang::key!("disconnect"), Order::Disconnect(d.id)),
    }
}

fn bluetooth_hit(b: &host::View, x: i32, y: i32) -> Option<Order> {
    let on = matches!(b.state, host::State::On | host::State::Starting);
    if bluetooth_toggle().contains(x, y) {
        return Some(Order::On(!on));
    }
    if b.state != host::State::On {
        return None;
    }
    match b.question {
        Some((_, q)) if bluetooth_answer(1).contains(x, y) => return Some(Order::Answer(false)).filter(|_| !matches!(q, Question::Type(_))),
        Some((_, q)) if bluetooth_answer(0).contains(x, y) => return Some(Order::Answer(!matches!(q, Question::Type(_)))),
        _ => {}
    }
    if foot_button(SEARCH_W).contains(x, y) {
        return Some(Order::Search);
    }
    b.devices.iter().flatten().take(BLUETOOTH_ROWS).enumerate().find_map(|(i, d)| {
        if bluetooth_button(i, 0).contains(x, y) {
            return Some(bluetooth_order(d).1);
        }
        (!matches!(d.status, Status::Found | Status::Pairing) && bluetooth_button(i, 1).contains(x, y)).then_some(Order::Forget(d.id))
    })
}
pub fn air_toggle() -> Rect {
    Rect::new(CX, ROWS_Y + 10, 36, 18)
}

/// The networks' table, and its row `i`.
pub fn near_table() -> Rect {
    Rect::new(PX, ROWS_Y + 48, PR - PX, 25 + wifi::SHOWN as i32 * 26)
}

pub fn near_row(i: usize) -> Rect {
    let t = near_table();
    Rect::new(t.x + 1, t.y + 25 + i as i32 * 26, t.w - 2, 26)
}

/// Under it, the network chosen: name, password, buttons.
fn form_row(i: i32) -> i32 {
    near_table().bottom() + 16 + i * 36
}

pub fn name_field() -> Rect {
    Rect::new(CX, form_row(0), 300, 28)
}

pub fn secret_field() -> Rect {
    Rect::new(CX, form_row(1), 300, 28)
}

pub fn join_button() -> Rect {
    Rect::new(CX, form_row(2), 146, 28)
}

pub fn forget_button() -> Rect {
    Rect::new(CX + 154, form_row(2), 146, 28)
}

pub const HIDDEN_W: i32 = 176;

/// What is at `(x, y)` on section `s`'s page, or in the list.
pub fn hit_at(s: Section, form: &wifi::Form, v: &View, x: i32, y: i32) -> Option<Hit> {
    if x < SIDE_W {
        return (0..SECTIONS.len()).find(|&i| side_row(i).contains(x, y)).map(Hit::Section);
    }
    let first = |n: usize, r: &dyn Fn(usize) -> Rect, h: &dyn Fn(usize) -> Hit| (0..n).find(|&i| r(i).contains(x, y)).map(h);
    match s {
        Section::Appearance => first(ACCENTS.len(), &accent_swatch, &Hit::Accent)
            .or_else(|| first(WALLS.len(), &wall_thumb, &Hit::Wall))
            .or_else(|| first(FRONTS.len(), &front_seg, &Hit::Front))
            .or_else(|| first(2, &style_seg, &Hit::Style))
            .or_else(|| first(v.pictures.len().min(MAX_PICTURES), &picture_row, &Hit::Picture)),
        Section::Taskbar => {
            let n = v.bar.pinned().len().min(PINS_SHOWN);
            first(EDGES.len(), &edge_seg, &Hit::Edge)
                .or_else(|| size_track().inset(-6).contains(x, y).then_some(Hit::Size))
                .or_else(|| first(VISIBILITIES.len(), &visibility_row, &Hit::Visibility))
                .or_else(|| first(2, &|i| align_seg(i == 1), &|i| Hit::Align(i == 1)))
                .or_else(|| first(4, &widget_check, &Hit::Widget))
                .or_else(|| first(2, &|i| corners_seg(i == 1), &|i| Hit::Corners(i == 1)))
                .or_else(|| first(n, &|i| pin_button(i, 0), &Hit::Up))
                .or_else(|| first(n, &|i| pin_button(i, 1), &Hit::Down))
                .or_else(|| first(n, &|i| pin_button(i, 2), &Hit::Unpin))
                .or_else(|| foot_button(RESET_W).contains(x, y).then_some(Hit::Reset))
        }
        Section::Display if !v.facts.modes.is_empty() => {
            arrows(mode_selector(), x, y).map(Hit::Mode).or_else(|| mode_button().contains(x, y).then_some(Hit::Screen))
        }
        Section::Sound if v.facts.sound.is_some() => {
            if volume_track().inset(-6).contains(x, y) {
                Some(Hit::Volume)
            } else if mute_toggle().contains(x, y) {
                Some(Hit::Mute)
            } else {
                test_button().contains(x, y).then_some(Hit::Test)
            }
        }
        Section::Bluetooth => bluetooth_hit(v.bluetooth?, x, y).map(Hit::Bluetooth),
        Section::WiFi if v.air.lack.is_none() => {
            let n = v.air.near.len().min(wifi::SHOWN);
            let on = |r: Rect, there: bool| there && r.contains(x, y);
            if on(air_toggle(), true) {
                Some(Hit::Air)
            } else if on(foot_button(HIDDEN_W), v.air.on) {
                Some(Hit::Hidden)
            } else if on(name_field(), form.asks_name()) {
                Some(Hit::Field(true))
            } else if on(secret_field(), form.asks_secret()) {
                Some(Hit::Field(false))
            } else if on(join_button(), form.chosen.is_some()) {
                Some(Hit::Join)
            } else if on(forget_button(), form.now(v.air.near).is_some_and(|n| n.known)) {
                Some(Hit::Forget)
            } else {
                first(n, &near_row, &Hit::Near)
            }
        }
        Section::Keyboard => arrows(selector(0), x, y).map(Hit::Layout).or_else(|| arrows(selector(1), x, y).map(Hit::Language)).or_else(|| {
            let touch = || first(3, &speed_seg, &|i| Hit::Speed(i as u8)).or_else(|| first(2, &touch_toggle, &Hit::Touch));
            v.touchpad.and_then(|_| touch())
        }),
        Section::DateTime => {
            arrows(selector(0), x, y).map(Hit::Zone).or_else(|| clock_toggle().contains(x, y).then_some(Hit::Clock))
        }
        Section::Power => first(3, &|i| power_button(i as i32), &|i| [Hit::Restart, Hit::ShutDown, Hit::Suspend][i])
            .or_else(|| (0..4).find_map(|i| arrows(selector(i as i32 + 1), x, y).map(|by| Hit::Sleep(i, by)))),
        Section::Services => first(v.services.len().min(MAX_SERVICES), &service_button, &Hit::Service),
        Section::Network if wall_toggle().contains(x, y) => Some(Hit::Firewall),
        Section::Network => first(v.open.len().min(MAX_OPEN), &open_button, &Hit::Forbid),
        Section::Printers => {
            let n = v.printers.len().min(MAX_SERVICES);
            let on = |i: usize, r: Rect| r.contains(x, y).then_some(i);
            (0..n)
                .find_map(|i| on(i, service_button(i)))
                .map(|i| if i < v.chosen { Printing::Remove(i) } else { Printing::Add(i) })
                .or_else(|| (1..n.min(v.chosen)).find_map(|i| on(i, use_button(i))).map(Printing::Use))
                .or_else(|| [Printing::Typed, Printing::Search, Printing::Test].into_iter().enumerate().find(|(i, p)| printer_button(*i).contains(x, y) && (*p != Printing::Test || v.chosen > 0)).map(|x| x.1))
                .map(Hit::Printer)
        }
        Section::Privacy => first(v.seers.len().min(MAX_SERVICES), &service_button, &Hit::Blind),
        _ => None,
    }
}

/// -1 or 1 for the left or right arrow of a selector.
fn arrows(r: Rect, x: i32, y: i32) -> Option<i32> {
    if !r.contains(x, y) {
        None
    } else if x < r.x + ARROW_W {
        Some(-1)
    } else if x >= r.right() - ARROW_W {
        Some(1)
    } else {
        None
    }
}

/// A layout's label ("French (AZERTY)").
pub fn layout_label(l: Layout) -> &'static str {
    LAYOUTS.iter().find(|x| x.0 == l).map_or("", |x| x.2)
}

/// The name of the accent `c`, if it is one of arcane's.
pub fn accent_name(c: Color) -> Option<&'static str> {
    ACCENTS.iter().find(|a| a.0 == c).map(|a| a.1)
}

/// The visibility's index (for the radio rows).
pub fn visibility_index(v: Visibility) -> usize {
    VISIBILITIES.iter().position(|x| x.0 == v).unwrap_or(0)
}

pub fn edge_index(e: Edge) -> usize {
    EDGES.iter().position(|x| x.0 == e).unwrap_or(0)
}
