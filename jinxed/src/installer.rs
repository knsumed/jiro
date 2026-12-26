//! The installer of docs/mockups/installer.html: five steps (region, disk,
//! account, install, done) in one window over the wallpaper. What it shows and what
//! keys and clicks do; jinxed's ui runs the `install::Job` and draws it.

use crate::account::{self, MAX_NAME, MAX_PASSWORD};
use crate::clock::DateTime;
use crate::keymap::LAYOUTS;
use crate::region::{self, Region, LANGUAGES, ZONES};
use crate::desktop::draw::{
    self, accent, Assets, BLACK, DARK_LINE, DIM, GREY, HOVER, LINE, PANEL, TEXT, TEXT_BRIGHT, TITLE_BG, WHITE,
};
use crate::gfx::{self, Canvas, Rect, CELL_H, CELL_W};
use crate::install::Phase;
use crate::keyboard::Key;
use crate::mbr;
use crate::settings::draw::Buf;
use lang::{key, say, t, tr};

mod glass;
#[cfg(test)]
mod tests;

pub const WIN_W: i32 = 760;
pub const WIN_H: i32 = 392;
const TITLE_H: i32 = 24;
const MAIN_H: i32 = 344;
const STEPS_W: i32 = 168;
const PANE_X: i32 = STEPS_W + 28;
const PANE_W: i32 = WIN_W - PANE_X - 28;
const LABEL_W: i32 = 140;
const FIELD_W: i32 = 300;
const FIELD_H: i32 = 30;
const FOOT_H: i32 = 56;
const DOT_STEP: i32 = 8;
/// The arrows at both ends of a region row.
const ARROW_W: i32 = 30;

pub const NO_DISK: &str = key!("no disk arcane can install on");
pub const TOO_SMALL: &str = key!("the disk is too small (128 MiB or more)");
pub const BAD_NAME: &str = key!("name: a-z 0-9 _ -, 16 at most, starting with a letter");
pub const BAD_PASSWORD: &str = key!("password: 1 to 64 characters");
pub const DIFFERENT: &str = key!("passwords differ");
pub const NOT_ASCII: &str = key!("letters a-z, digits and symbols only: that key was not typed");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    /// Language, keyboard and time zone.
    Region,
    Disk,
    Account,
    Install,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Password,
    Again,
}

/// The region step's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Language,
    Keyboard,
    Zone,
    /// A box to try the keyboard in.
    Try,
}

/// What a key or a click asks jinxed to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// Close the installer: the live desktop.
    Close,
    /// Make the account (`name`, `password`) and start the job.
    Start,
    Restart,
    /// The keyboard or the time zone changed: use them now.
    Region,
}

/// The disk arcane would go on.
#[derive(Clone, Copy)]
pub struct Target {
    /// jinxed's name for it: "ata0", "sata0", "nvme0".
    pub name: &'static str,
    pub sectors: u64,
    pub model: [u8; 40],
    pub model_len: usize,
    /// It has an arcane, that can be updated.
    pub arcane: bool,
}

impl Target {
    pub fn new(name: &'static str, sectors: u64, model: &str) -> Target {
        let mut t = Target { name, sectors, model: [0; 40], model_len: 0, arcane: false };
        let m: &[u8] = model.as_bytes();
        let n = m.len().min(40);
        t.model[..n].copy_from_slice(&m[..n]);
        t.model_len = n;
        t
    }

    pub fn model(&self) -> &str {
        core::str::from_utf8(&self.model[..self.model_len]).unwrap_or("")
    }

    pub fn big_enough(&self) -> bool {
        self.sectors >= mbr::MIN_SECTORS as u64
    }
}

struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    const fn new() -> Self {
        Text { bytes: [0; N], len: 0 }
    }

    fn get(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn push(&mut self, c: u8) {
        if self.len < N {
            self.bytes[self.len] = c;
            self.len += 1;
        }
    }

    fn clear(&mut self) {
        self.bytes = [0; N];
        self.len = 0;
    }
}

/// Disks the disk step offers at most: all that jinxed keeps.
pub const MAX_TARGETS: usize = 27;
/// Disks it shows at a time.
const DISK_ROWS: usize = 4;

pub struct Installer {
    step: Step,
    targets: [Option<Target>; MAX_TARGETS],
    n_targets: usize,
    /// The disk chosen, in `targets`.
    chosen: usize,
    /// An arcane already on the disk is updated, its files kept.
    keep: bool,
    name: Text<MAX_NAME>,
    password: Text<MAX_PASSWORD>,
    again: Text<MAX_PASSWORD>,
    focus: Field,
    error: Option<&'static str>,
    progress: (u64, u64),
    phase: Phase,
    files: (u32, u32),
    left: Option<u64>,
    failed: Option<&'static str>,
    region: Region,
    pick: Pick,
    tried: Text<32>,
    /// The CMOS clock, for the time zone's time.
    utc: Option<DateTime>,
    /// Drawn in glass: its close button is at the left, as the windows'.
    glass: bool,
}

impl Installer {
    /// The disks arcane can go on, in jinxed's order (the first chosen).
    pub fn new(disks: &[Target]) -> Installer {
        let mut targets = [None; MAX_TARGETS];
        let n_targets = disks.len().min(MAX_TARGETS);
        for (t, d) in targets.iter_mut().zip(disks) {
            *t = Some(*d);
        }
        let mut i = Installer {
            step: Step::Region,
            targets,
            n_targets,
            chosen: 0,
            keep: true,
            name: Text::new(),
            password: Text::new(),
            again: Text::new(),
            focus: Field::Name,
            progress: (0, 1),
            phase: Phase::Esp,
            files: (0, 0),
            left: None,
            failed: None,
            region: Region::new(),
            pick: Pick::Language,
            tried: Text::new(),
            utc: None,
            glass: false,
            error: None,
        };
        i.error = i.disk_error();
        i
    }

    /// What is wrong with the disk chosen, if anything.
    fn disk_error(&self) -> Option<&'static str> {
        match self.target() {
            None => Some(NO_DISK),
            Some(t) if !t.big_enough() => Some(TOO_SMALL),
            Some(_) => None,
        }
    }

    /// Chooses disk `k` (on the disk step).
    fn choose(&mut self, k: usize) {
        if k < self.n_targets {
            self.chosen = k;
            self.error = self.disk_error();
        }
    }

    /// The arcane on the disk chosen is updated, not erased.
    pub fn updates(&self) -> bool {
        self.keep && self.target().is_some_and(|t| t.arcane)
    }

    /// The disks listed.
    pub fn targets(&self) -> &[Option<Target>] {
        &self.targets[..self.n_targets]
    }

    /// The disks shown: the page of the one chosen.
    fn shown(&self) -> core::ops::Range<usize> {
        let first = self.chosen / DISK_ROWS * DISK_ROWS;
        first..(first + DISK_ROWS).min(self.n_targets)
    }

    /// Which of `targets` is chosen.
    pub fn chosen(&self) -> usize {
        self.chosen
    }

    pub fn region(&self) -> Region {
        self.region
    }

    pub fn pick(&self) -> Pick {
        self.pick
    }

    /// What was typed in the keyboard's try box.
    pub fn tried(&self) -> &str {
        core::str::from_utf8(self.tried.get()).unwrap_or("")
    }

    pub fn set_glass(&mut self, on: bool) {
        self.glass = on;
    }

    pub fn set_time(&mut self, utc: DateTime) {
        self.utc = Some(utc);
    }

    /// The next (`by` 1) or previous (`by` -1) value of a region row.
    fn turn(&mut self, p: Pick, by: i32) -> Action {
        let step = |i: usize, n: usize| ((i as i32 + by).rem_euclid(n as i32)) as usize;
        let r = &mut self.region;
        match p {
            Pick::Language => r.language = step(r.language, LANGUAGES.len()),
            Pick::Keyboard => {
                let i = LAYOUTS.iter().position(|l| l.0 == r.keyboard).unwrap_or(0);
                r.keyboard = LAYOUTS[step(i, LAYOUTS.len())].0;
                self.tried.clear();
            }
            Pick::Zone => r.zone = step(r.zone, ZONES.len()),
            Pick::Try => return Action::None,
        }
        Action::Region
    }

    pub fn step(&self) -> Step {
        self.step
    }

    pub fn error(&self) -> Option<&'static str> {
        self.error
    }

    pub fn focus(&self) -> Field {
        self.focus
    }

    /// The disk chosen.
    pub fn target(&self) -> Option<Target> {
        self.targets.get(self.chosen).copied().flatten()
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(self.name.get()).unwrap_or("")
    }

    pub fn password(&self) -> &[u8] {
        self.password.get()
    }

    /// Forgets the passwords (once the account is made).
    pub fn clear_passwords(&mut self) {
        self.password.clear();
        self.again.clear();
    }

    pub fn failed(&self) -> Option<&'static str> {
        self.failed
    }

    fn can_go_on(&self) -> bool {
        match self.step {
            Step::Region => true,
            Step::Disk => self.target().is_some_and(|t| t.big_enough()),
            Step::Account => true,
            Step::Install => false,
            Step::Done => true,
        }
    }

    fn can_go_back(&self) -> bool {
        matches!(self.step, Step::Disk | Step::Account)
    }

    fn can_close(&self) -> bool {
        self.step != Step::Install || self.failed.is_some()
    }

    fn next(&mut self) -> Action {
        if !self.can_go_on() {
            return Action::None;
        }
        match self.step {
            Step::Region => {
                self.step = Step::Disk;
                Action::None
            }
            Step::Disk if self.updates() => {
                self.step = Step::Install;
                Action::Start
            }
            Step::Disk => {
                self.step = Step::Account;
                self.focus = Field::Name;
                Action::None
            }
            Step::Account => {
                self.error = if !account::valid_name(self.name()) {
                    self.focus = Field::Name;
                    Some(BAD_NAME)
                } else if !account::valid_password(self.password.get()) {
                    self.focus = Field::Password;
                    Some(BAD_PASSWORD)
                } else if self.password.get() != self.again.get() {
                    self.again.clear();
                    self.focus = Field::Again;
                    Some(DIFFERENT)
                } else {
                    None
                };
                if self.error.is_some() {
                    return Action::None;
                }
                self.step = Step::Install;
                Action::Start
            }
            Step::Install => Action::None,
            Step::Done => Action::Restart,
        }
    }

    fn back(&mut self) {
        match self.step {
            Step::Disk => self.step = Step::Region,
            Step::Account => {
                self.step = Step::Disk;
                // The disk's own error, if it has one.
                self.error = self.disk_error();
                self.clear_passwords();
            }
            _ => {}
        }
    }

    pub fn key(&mut self, k: Key) -> Action {
        const PICKS: [Pick; 4] = [Pick::Language, Pick::Keyboard, Pick::Zone, Pick::Try];
        let at = PICKS.iter().position(|&p| p == self.pick).unwrap_or(0);
        match (self.step, k) {
            (Step::Region, Key::Tab | Key::Down) => {
                self.pick = PICKS[(at + 1) % 4];
                Action::None
            }
            (Step::Region, Key::Up) => {
                self.pick = PICKS[(at + 3) % 4];
                Action::None
            }
            (Step::Region, Key::Left) => self.turn(self.pick, -1),
            (Step::Region, Key::Right) => self.turn(self.pick, 1),
            (Step::Region, Key::Char(c)) if self.pick == Pick::Try => {
                let mut b = [0u8; 4];
                for &x in c.encode_utf8(&mut b).as_bytes() {
                    self.tried.push(x);
                }
                // Keep whole characters: a full box starts again.
                if core::str::from_utf8(self.tried.get()).is_err() {
                    self.tried.clear();
                }
                Action::None
            }
            (Step::Region, Key::Backspace) if self.pick == Pick::Try => {
                let mut n = self.tried.len;
                while n > 0 {
                    n -= 1;
                    if core::str::from_utf8(&self.tried.bytes[..n]).is_ok() {
                        break;
                    }
                }
                self.tried.len = n;
                Action::None
            }
            (Step::Disk, Key::Tab | Key::Down) if self.n_targets > 0 => {
                self.choose((self.chosen + 1) % self.n_targets);
                Action::None
            }
            (Step::Disk, Key::Up) if self.n_targets > 0 => {
                self.choose((self.chosen + self.n_targets - 1) % self.n_targets);
                Action::None
            }
            (Step::Disk, Key::Char(' ')) if self.target().is_some_and(|t| t.arcane) => {
                self.keep = !self.keep;
                Action::None
            }
            (Step::Account, Key::Tab | Key::Down) => {
                self.focus = match self.focus {
                    Field::Name => Field::Password,
                    Field::Password => Field::Again,
                    Field::Again => Field::Name,
                };
                Action::None
            }
            (Step::Account, Key::Up) => {
                self.focus = match self.focus {
                    Field::Name => Field::Again,
                    Field::Password => Field::Name,
                    Field::Again => Field::Password,
                };
                Action::None
            }
            (Step::Account, Key::Char(c)) if !(' '..='~').contains(&c) => {
                // An é or a ß would be dropped at the login too: say so,
                // rather than store a shorter password than was typed.
                self.error = Some(NOT_ASCII);
                Action::None
            }
            (Step::Account, Key::Char(c)) => {
                if self.error == Some(NOT_ASCII) {
                    self.error = None;
                }
                match self.focus {
                    Field::Name => self.name.push(c as u8),
                    Field::Password => self.password.push(c as u8),
                    Field::Again => self.again.push(c as u8),
                }
                Action::None
            }
            (Step::Account, Key::Backspace) => {
                let t = match self.focus {
                    Field::Name => &mut self.name.len,
                    Field::Password => &mut self.password.len,
                    Field::Again => &mut self.again.len,
                };
                *t = t.saturating_sub(1);
                Action::None
            }
            (Step::Account, Key::CtrlC) => {
                match self.focus {
                    Field::Name => self.name.clear(),
                    Field::Password => self.password.clear(),
                    Field::Again => self.again.clear(),
                }
                Action::None
            }
            (_, Key::Enter) => self.next(),
            _ => Action::None,
        }
    }

    pub fn click(&mut self, x: i32, y: i32) -> Action {
        if close_button(self.glass).contains(x, y) && self.can_close() {
            self.clear_passwords();
            return Action::Close;
        }
        if next_button().contains(x, y) {
            return self.next();
        }
        if back_button().contains(x, y) {
            self.back();
            return Action::None;
        }
        if self.step == Step::Region {
            for (p, n) in [(Pick::Language, 0), (Pick::Keyboard, 1), (Pick::Zone, 2), (Pick::Try, 3)] {
                let r = field(n);
                if r.contains(x, y) {
                    self.pick = p;
                    if p != Pick::Try && x < r.x + ARROW_W {
                        return self.turn(p, -1);
                    }
                    if p != Pick::Try && x >= r.right() - ARROW_W {
                        return self.turn(p, 1);
                    }
                }
            }
        }
        if self.step == Step::Disk {
            let shown = self.shown();
            if let Some(k) = shown.clone().find(|&k| disk_row(k - shown.start).contains(x, y)) {
                self.choose(k);
            } else if disk_head().contains(x, y) && self.n_targets > DISK_ROWS {
                self.choose(if shown.end < self.n_targets { shown.end } else { 0 });
            } else if self.target().is_some_and(|t| t.arcane) && keep_box(shown.len()).contains(x, y) {
                self.keep = !self.keep;
            }
        }
        if self.step == Step::Account {
            for (f, r) in [(Field::Name, 0), (Field::Password, 1), (Field::Again, 2)] {
                if field(r).contains(x, y) {
                    self.focus = f;
                }
            }
        }
        Action::None
    }

    /// Where the job is.
    pub fn working(&mut self, done: u64, total: u64, phase: Phase, files: (u32, u32), left: Option<u64>) {
        self.progress = (done, total.max(1));
        self.phase = phase;
        self.files = files;
        self.left = left;
    }

    /// What of the job shows; the count of files goes with the percent.
    pub fn at(&self) -> (Step, u64, Phase, Option<u64>, bool) {
        (self.step, self.percent(), self.phase, self.left, self.failed.is_some())
    }

    pub fn finished(&mut self) {
        self.step = Step::Done;
        self.left = None;
    }

    pub fn fail(&mut self, why: &'static str) {
        self.failed = Some(why);
    }

    pub fn percent(&self) -> u64 {
        (self.progress.0.min(self.progress.1) * 100 / self.progress.1).min(100)
    }
}

/// The window, where the mockup puts it (centred across).
pub fn window() -> Rect {
    Rect::new(draw::sx(720) - WIN_W / 2, draw::sy(170), WIN_W, WIN_H)
}

/// The window with its shadow, that of glass being the larger: what a key
/// changes.
pub fn area() -> Rect {
    window().inset(-(crate::glass::SHADOW + 6))
}

pub fn close_button(glass: bool) -> Rect {
    let w = window();
    Rect::new(if glass { w.x + 16 } else { w.right() - 4 - 16 }, w.y + if glass { 12 } else { 4 }, 16, 16)
}

fn pane() -> Rect {
    let w = window();
    Rect::new(w.x + PANE_X, w.y + TITLE_H + 20, PANE_W, MAIN_H - 20)
}

fn foot_y() -> i32 {
    window().y + TITLE_H + MAIN_H - FOOT_H
}

pub fn next_button() -> Rect {
    let p = pane();
    // "next", "update" or "restart", and the arrow.
    let words = [t!("next"), t!("update"), t!("restart")].map(gfx::width);
    let w = words.into_iter().max().unwrap_or(0) + 24;
    Rect::new(p.right() - w, foot_y() + 14, w, 28)
}

pub fn back_button() -> Rect {
    let n = next_button();
    Rect::new(n.x - 8 - 60, n.y, 60, 28)
}

/// The disk step's list: its head, then a row a disk.
fn disk_list(rows: usize) -> Rect {
    let p = pane();
    let body = p.y + 2 * CELL_H + 2 + CELL_H + 12;
    Rect::new(p.x, body + 6, p.w, 26 + DISK_ROW_H * rows.max(1) as i32 + 2)
}

const DISK_ROW_H: i32 = 34;

/// The head of the disk step's list: a click shows the next disks.
fn disk_head() -> Rect {
    let list = disk_list(1);
    Rect::new(list.x, list.y, list.w, 26)
}

/// The disk step's row `k` of those shown.
pub fn disk_row(k: usize) -> Rect {
    let list = disk_list(1);
    Rect::new(list.x + 1, list.y + 27 + k as i32 * DISK_ROW_H, list.w - 2, DISK_ROW_H)
}

/// The disk step's line to keep an arcane's files, under a list of `rows`.
pub fn keep_box(rows: usize) -> Rect {
    let list = disk_list(rows);
    Rect::new(list.x, list.bottom() + 10, list.w, 28)
}

/// The account step's field `n` (name, password, password again), and the
/// region step's rows.
pub fn field(n: i32) -> Rect {
    let p = pane();
    Rect::new(p.x + LABEL_W, p.y + 58 + n * (FIELD_H + 12), FIELD_W, FIELD_H)
}

fn size_text(sectors: u64, out: &mut [u8; 16]) -> usize {
    let mib = sectors / 2048;
    let (n, unit) = if mib >= 10 * 1024 { (mib / 1024, t!("GiB")) } else { (mib, t!("MiB")) };
    // The most sectors a disk can say it has are 2^34 GiB.
    let mut digits = [0u8; 11];
    let mut k = 0;
    let mut v = n;
    loop {
        digits[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in 0..k {
        out[i] = digits[k - 1 - i];
    }
    out[k] = b' ';
    out[k + 1..k + 4].copy_from_slice(unit.as_bytes());
    k + 4
}

fn number(n: u64, out: &mut [u8]) -> usize {
    let mut digits = [0u8; 20];
    let mut k = 0;
    let mut v = n;
    loop {
        digits[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let k = k.min(out.len());
    for i in 0..k {
        out[i] = digits[k - 1 - i];
    }
    k
}

fn button(c: &mut Canvas, a: &Assets, r: Rect, label: &str, go: bool, on: bool) {
    #[cfg(test)]
    assert!(gfx::width(label) + if go { 22 } else { 4 } <= r.w, "{label:?} does not fit");
    c.fill(r, BLACK);
    let (border, color) = match (go, on) {
        (_, false) => (DARK_LINE, 0x4a4a4a),
        (true, true) => (accent(), WHITE),
        (false, true) => (LINE, TEXT_BRIGHT),
    };
    c.frame(r, border);
    let x = r.x + (r.w - gfx::width(label) - if go { 14 } else { 0 }) / 2;
    let end = c.text(x, r.y + (r.h - CELL_H) / 2, label, color, &a.font);
    if go && on {
        // The arrow.
        let (x, y) = (end + 6, r.y + r.h / 2);
        c.line(x, y, x + 6, y, accent());
        c.line(x + 3, y - 3, x + 6, y, accent());
        c.line(x + 3, y + 3, x + 6, y, accent());
    }
}

const ORDER: [Step; 5] = [Step::Region, Step::Disk, Step::Account, Step::Install, Step::Done];
const STEPS: [&str; 5] = [key!("region"), key!("disk"), key!("account"), key!("install"), key!("done")];

impl Installer {
    /// The title of the step, and what it is about.
    fn heading(&self) -> (&'static str, &'static str) {
        match self.step {
            Step::Region => (t!(">region"), t!("language, keyboard and time")),
            Step::Disk => (t!(">disk"), t!("where arcane goes")),
            Step::Account => (t!(">account"), t!("who uses this computer")),
            Step::Install => (t!(">install"), t!("do not turn the computer off")),
            Step::Done if self.updates() => (t!(">done"), t!("arcane is updated, your files are as they were")),
            Step::Done => (t!(">done"), t!("arcane is installed")),
        }
    }

    fn next_label(&self) -> &'static str {
        match self.step {
            Step::Done => t!("restart"),
            Step::Disk if self.updates() => t!("update"),
            _ => t!("next"),
        }
    }

    /// The rows of the region step.
    fn region_rows(&self) -> [(&'static str, Pick, &'static str); 3] {
        let r = &self.region;
        [
            (t!("language"), Pick::Language, r.language_name()),
            (t!("keyboard"), Pick::Keyboard, LAYOUTS.iter().find(|l| l.0 == r.keyboard).map_or("", |l| tr(l.2))),
            (t!("time zone"), Pick::Zone, r.zone_name()),
        ]
    }

    /// The disks shown, of how many: "5-8 / 9".
    fn page(&self) -> Buf<16> {
        let shown = self.shown();
        let mut b = Buf::new();
        let _ = core::fmt::write(&mut b, format_args!("{}-{} / {}", shown.start + 1, shown.end, self.n_targets));
        b
    }

    /// What an install does, in order.
    fn phases(&self) -> &'static [(Phase, &'static str)] {
        if self.updates() {
            &[(Phase::Copy, key!("arcane's files")), (Phase::Boot, key!("EFI partition"))]
        } else {
            &[
                (Phase::Esp, key!("EFI partition")),
                (Phase::Jfs, key!("JFS and the account")),
                (Phase::Copy, key!("copying files")),
                (Phase::Table, key!("partition table")),
            ]
        }
    }
}

fn str_of(b: &[u8]) -> &str {
    core::str::from_utf8(b).unwrap_or("")
}

/// Draws the screen inside the canvas's clip.
pub fn draw(c: &mut Canvas, a: &Assets, i: &Installer) {
    draw::wallpaper(c, a);
    if let Some(k) = a.glass() {
        return glass::draw(c, a, k, i);
    }
    let w = window();
    c.fill_alpha(Rect::new(w.x + 6, w.bottom(), w.w, 6), BLACK, 153);
    c.fill_alpha(Rect::new(w.right(), w.y + 6, 6, w.h - 6), BLACK, 153);
    c.fill(w, BLACK);
    c.frame(w, LINE);

    // Title bar.
    let t = Rect::new(w.x + 1, w.y + 1, w.w - 2, TITLE_H - 1);
    c.fill(t, TITLE_BG);
    c.fill(Rect::new(w.x, w.y + TITLE_H, w.w, 1), LINE);
    c.fill(Rect::new(w.x + 8, w.y + 10, 6, 6), accent());
    c.text(w.x + 22, w.y + (TITLE_H - CELL_H) / 2 + 1, t!("install arcane"), TEXT, &a.font);
    let x = close_button(false);
    c.fill(x, BLACK);
    c.frame(x, if i.can_close() { LINE } else { DARK_LINE });
    let cross = if i.can_close() { TEXT } else { DARK_LINE };
    c.line(x.x + 4, x.y + 4, x.x + 11, x.y + 11, cross);
    c.line(x.x + 11, x.y + 4, x.x + 4, x.y + 11, cross);

    // Steps.
    let top = w.y + TITLE_H + 1;
    let s = Rect::new(w.x + 1, top, STEPS_W - 1, MAIN_H - 1);
    c.fill(s, PANEL);
    c.fill(Rect::new(w.x + STEPS_W, top, 1, MAIN_H - 1), DARK_LINE);
    c.text(w.x + 16, top + 16, t!(">install"), DIM, &a.font);
    for (n, name) in STEPS.iter().enumerate() {
        let r = Rect::new(w.x + 1, top + 42 + n as i32 * 32, STEPS_W - 1, 32);
        let me = ORDER[n];
        let ty = r.y + (32 - CELL_H) / 2;
        let digit = [b'1' + n as u8];
        let (num, label) = if me == i.step {
            c.fill(r, HOVER);
            c.fill(Rect::new(r.right() - 16 - 6, r.y + 13, 6, 6), accent());
            (BLACK, BLACK)
        } else if me < i.step {
            c.text(r.right() - 8 - 2 * CELL_W, ty, t!("ok"), DIM, &a.font);
            (DIM, TEXT_BRIGHT)
        } else {
            (GREY, GREY)
        };
        c.text(r.x + 15, ty, str_of(&digit), num, &a.font);
        c.text(r.x + 37, ty, tr(name), label, &a.font);
    }

    // The pane.
    let p = pane();
    let (title, sub) = i.heading();
    c.text_2x(p.x, p.y, title, WHITE, &a.font);
    let sub_y = p.y + 2 * CELL_H + 2;
    match i.failed {
        Some(why) => {
            c.fill(Rect::new(p.x, sub_y + 5, 6, 6), accent());
            let what = if i.updates() { t!("update failed: ") } else { t!("install failed: ") };
            let x = c.text(p.x + 14, sub_y, what, accent(), &a.font);
            c.text(x, sub_y, tr(why), accent(), &a.font);
        }
        None => {
            c.text(p.x, sub_y, sub, DIM, &a.font);
        }
    }
    let body = sub_y + CELL_H + 12;
    match i.step {
        Step::Region => draw_region(c, a, i, p),
        Step::Disk => draw_disk(c, a, i, p, body),
        Step::Account => draw_account(c, a, i, p),
        Step::Install => draw_install(c, a, i, p, body),
        Step::Done => {
            let note = Rect::new(p.x, body + 10, p.w, 40);
            c.frame(note, DARK_LINE);
            c.text(note.x + 12, note.y + 12, t!("remove the USB stick, then restart"), TEXT_BRIGHT, &a.font);
        }
    }

    // Foot and status bar.
    let fy = foot_y();
    c.fill(Rect::new(p.x, fy, p.w, 1), DARK_LINE);
    if i.step != Step::Done {
        button(c, a, back_button(), t!("back"), false, i.can_go_back());
    }
    button(c, a, next_button(), i.next_label(), true, i.can_go_on());
    let sy = w.y + TITLE_H + MAIN_H;
    c.fill(Rect::new(w.x + 1, sy, w.w - 2, 1), DARK_LINE);
    let ty = sy + 1 + (WIN_H - TITLE_H - MAIN_H - 2 - CELL_H) / 2;
    c.text(w.x + 8, ty, t!("jinxed · installer"), DIM, &a.font);
    let mut step = Buf::<24>::new();
    let _ = say!(step, "step {}/5", i.step as u8 + 1);
    c.text(w.right() - 8 - gfx::width(step.as_str()), ty, step.as_str(), DIM, &a.font);
}

fn error_line(c: &mut Canvas, a: &Assets, x: i32, y: i32, e: &str) {
    c.text(x, y, "!", accent(), &a.font);
    c.text(x + 2 * CELL_W, y, tr(e), accent(), &a.font);
}

fn draw_disk(c: &mut Canvas, a: &Assets, i: &Installer, p: Rect, _y: i32) {
    let shown = i.shown();
    let list = disk_list(shown.len());
    c.frame(list, LINE);
    c.text(list.x + 12, list.y + 5, t!("disk"), DIM, &a.font);
    c.text(list.x + 12 + 84, list.y + 5, t!("size"), DIM, &a.font);
    c.text(list.x + 12 + 180, list.y + 5, t!("model"), DIM, &a.font);
    c.fill(Rect::new(list.x + 1, list.y + 26, list.w - 2, 1), DARK_LINE);
    if i.n_targets > DISK_ROWS {
        let page = i.page();
        let x = list.right() - 12 - 2 * CELL_W;
        c.text(x, list.y + 5, " >", TEXT, &a.font);
        c.text(x - gfx::width(page.as_str()), list.y + 5, page.as_str(), TEXT, &a.font);
    }
    if i.n_targets == 0 {
        let row = disk_row(0);
        c.text(row.x + 11, row.y + (DISK_ROW_H - CELL_H) / 2, t!("none"), GREY, &a.font);
    }
    for k in shown.clone() {
        let Some(t) = &i.targets[k] else { continue };
        let row = disk_row(k - shown.start);
        let ty = row.y + (DISK_ROW_H - CELL_H) / 2;
        let chosen = k == i.chosen;
        let fg = if chosen { BLACK } else { TEXT };
        if chosen {
            c.fill(row, HOVER);
        }
        c.text(row.x + 11, ty, t.name, fg, &a.font);
        let mut size = [0u8; 16];
        let n = size_text(t.sectors, &mut size);
        c.text(row.x + 11 + 84, ty, str_of(&size[..n]), fg, &a.font);
        let room = ((row.w - 11 - 180 - 30) / CELL_W) as usize;
        let m = t.model();
        c.text(row.x + 11 + 180, ty, &m[..m.len().min(room)], fg, &a.font);
        if chosen {
            c.fill(Rect::new(row.right() - 12 - 6, row.y + 14, 6, 6), accent());
        }
    }
    let mut wy = list.bottom() + 16;
    if i.error.is_none() && i.target().is_some_and(|t| t.arcane) {
        let r = keep_box(shown.len());
        let b = Rect::new(r.x + 1, r.y + 7, 13, 13);
        c.frame(b, TEXT);
        if i.keep {
            c.fill(Rect::new(b.x + 3, b.y + 3, 7, 7), accent());
        }
        let x = c.text(b.right() + 10, wy, t!("arcane is on this disk: update it, keep my files"), TEXT_BRIGHT, &a.font);
        c.text(x, wy, t!(" (space)"), DIM, &a.font);
        wy = r.bottom() + 4;
    }
    match i.error {
        _ if i.updates() => {}
        Some(e) => error_line(c, a, p.x, wy, e),
        None => error_line(c, a, p.x, wy, key!("everything on this disk will be erased")),
    }
}

fn draw_region(c: &mut Canvas, a: &Assets, i: &Installer, p: Rect) {
    let r = &i.region;
    for (n, (label, pick, value)) in i.region_rows().iter().enumerate() {
        let f = field(n as i32);
        c.text(p.x, f.y + (FIELD_H - CELL_H) / 2, label, DIM, &a.font);
        c.fill(f, BLACK);
        let on = i.pick == *pick;
        c.frame(f, if on { TEXT } else { LINE });
        // The arrows, in boxes of their own.
        let fg = if on { TEXT_BRIGHT } else { DIM };
        let (mid, l, rr) = (f.y + f.h / 2, f.x + 12, f.right() - 12);
        c.fill(Rect::new(f.x + ARROW_W - 1, f.y + 1, 1, f.h - 2), DARK_LINE);
        c.fill(Rect::new(f.right() - ARROW_W, f.y + 1, 1, f.h - 2), DARK_LINE);
        c.line(l + 4, mid - 4, l, mid, fg);
        c.line(l, mid, l + 4, mid + 4, fg);
        c.line(rr - 4, mid - 4, rr, mid, fg);
        c.line(rr, mid, rr - 4, mid + 4, fg);
        let x = f.x + (f.w - value.chars().count() as i32 * CELL_W) / 2;
        c.text(x, mid - CELL_H / 2, value, if on { WHITE } else { TEXT_BRIGHT }, &a.font);
    }
    // The time in the zone chosen.
    if let Some(utc) = i.utc {
        let t = region::local(r.zone, utc).time();
        let f = field(2);
        c.text(f.right() + 12, f.y + (FIELD_H - CELL_H) / 2, str_of(&t), TEXT, &a.font);
    }
    // A box to try the keys in.
    let f = field(3);
    c.text(p.x, f.y + (FIELD_H - CELL_H) / 2, t!("try the keys"), DIM, &a.font);
    c.fill(f, BLACK);
    let on = i.pick == Pick::Try;
    c.frame(f, if on { TEXT } else { LINE });
    let mid = f.y + f.h / 2;
    let x = c.text(f.x + 10, mid - CELL_H / 2, i.tried(), TEXT_BRIGHT, &a.font);
    if on {
        c.fill(Rect::new(x + 1, mid - 8, 9, 16), WHITE);
    }
    let y = f.bottom() + 18;
    let (_, name, _, spoken) = LANGUAGES[r.language.min(LANGUAGES.len() - 1)];
    if spoken {
        c.text(p.x, y, t!("arrows or clicks change a row; tab goes to the next"), DIM, &a.font);
    } else {
        let x = c.text(p.x, y, t!("arcane speaks English for now: "), DIM, &a.font);
        let x = c.text(x, y, name, TEXT_BRIGHT, &a.font);
        c.text(x, y, t!(" comes later"), DIM, &a.font);
    }
}

fn draw_account(c: &mut Canvas, a: &Assets, i: &Installer, p: Rect) {
    let rows: [(&str, Field, &[u8]); 3] = [
        (t!("name"), Field::Name, i.name.get()),
        (t!("password"), Field::Password, i.password.get()),
        (t!("password again"), Field::Again, i.again.get()),
    ];
    for (n, (label, f, text)) in rows.iter().enumerate() {
        let r = field(n as i32);
        c.text(p.x, r.y + (FIELD_H - CELL_H) / 2, label, DIM, &a.font);
        c.fill(r, BLACK);
        let focused = i.focus == *f;
        c.frame(r, if focused { TEXT } else { LINE });
        let mid = r.y + r.h / 2;
        let mut x = r.x + 10;
        if *f == Field::Name {
            x = c.text(x, mid - CELL_H / 2, str_of(text), TEXT_BRIGHT, &a.font);
        } else {
            let room = ((r.w - 20 - 10) / DOT_STEP) as usize;
            for _ in 0..text.len().min(room) {
                c.fill(Rect::new(x + 2, mid - 2, 4, 4), TEXT_BRIGHT);
                x += DOT_STEP;
            }
        }
        if focused {
            c.fill(Rect::new(x + 1, mid - 8, 9, 16), WHITE);
        }
    }
    let y = field(2).bottom() + 22;
    match i.error {
        Some(e) => error_line(c, a, p.x, y + 11, e),
        None => {
            let note = Rect::new(p.x, y, p.w, 40);
            c.frame(note, DARK_LINE);
            let x = c.text(note.x + 12, note.y + 12, t!("arcane has one account; your files live in "), DIM, &a.font);
            let x = c.text(x, note.y + 12, "/arcane/home", TEXT_BRIGHT, &a.font);
            c.text(x, note.y + 12, ".", DIM, &a.font);
        }
    }
}

fn draw_install(c: &mut Canvas, a: &Assets, i: &Installer, p: Rect, y: i32) {
    let bar = Rect::new(p.x, y + 10, p.w, 14);
    c.fill(bar, BLACK);
    c.frame(bar, LINE);
    let inner = bar.w - 4;
    let pct = i.percent();
    c.fill(Rect::new(bar.x + 2, bar.y + 2, inner * pct as i32 / 100, bar.h - 4), accent());
    let ty = bar.bottom() + 8;
    let mut buf = Buf::<8>::new();
    let _ = say!(buf, "{}%", pct);
    c.text(p.x, ty, buf.as_str(), DIM, &a.font);
    if let Some(m) = i.left {
        let mut t = Buf::<40>::new();
        let _ = say!(t, "about {} min left", m);
        c.text(p.right() - gfx::width(t.as_str()), ty, t.as_str(), DIM, &a.font);
    }

    // One line per phase, up to the current one.
    let log = Rect::new(p.x, ty + CELL_H + 14, p.w, 4 * 19 + 16);
    c.frame(log, DARK_LINE);
    let mut ly = log.y + 8;
    for &(phase, label) in i.phases() {
        if phase > i.phase {
            break;
        }
        let now = phase == i.phase && i.step == Step::Install;
        let color = if now { TEXT_BRIGHT } else { DIM };
        c.text(log.x + 12, ly, tr(label), color, &a.font);
        let rx = log.x + 12 + 28 * CELL_W;
        if !now {
            c.text(rx, ly, t!("ok"), DIM, &a.font);
        } else if i.failed.is_some() {
            c.text(rx, ly, t!("failed"), accent(), &a.font);
        } else if phase == Phase::Copy {
            let mut t = [0u8; 24];
            let mut k = number(i.files.0 as u64, &mut t);
            t[k] = b'/';
            k += 1;
            k += number(i.files.1 as u64, &mut t[k..]);
            c.text(rx, ly, str_of(&t[..k]), color, &a.font);
        }
        ly += 19;
    }
}
