//! The desktop on the graphics screen. jyu's cells live in RAM and
//! are drawn in the jyu window; the mouse moves the pointer; the taskbar
//! shows the clock and the volume.
//!
//! Programs can have one window each (`window`, `draw`, `event`): jinxed
//! keeps a copy of its pixels and a queue of its events. Linux programs
//! get theirs from the Wayland compositor (`wl_*`), as many as they open.
//!
//! Runs in jsh's task (`poll`, from both of jsh's waiting loops) and in
//! programs' syscalls; jinxed code is never interrupted by another task, so
//! the statics below are never used by two at once, and nothing here draws
//! on the screen except `poll`. Without a framebuffer everything here does
//! nothing and jyu stays in VGA text.

use core::ptr::addr_of_mut;

use jinxed::desktop::draw::{self, Assets, Status, POINTER_H, POINTER_W};
use jinxed::desktop::{self, event, Action, Desktop, Item, Kind, Owner, Window};
use jinxed::gfx::{over, Canvas, Color, Mask, Rect, Region, CELL_H, CELL_W};
use jinxed::account::{self, Account};
use jinxed::clip::Clip;
use jinxed::jyu::select::{Selection, TEXT_MAX};
use jinxed::jyu::vt::{Point, Shape};
use jinxed::keyboard::{Desk, Key};
use jinxed::install::{self, Refused, State};
use jinxed::installer::{self, Installer};
use jinxed::launchers;
use jinxed::login::{self, Click, Login};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::PAGE;
use jinxed::powerbox::{self, Answer, PowerBox};
use jinxed::screen::{Cell, Cells, Colour, Screen, HEIGHT, MAX_COLS, MAX_ROWS, STRIKE, UNDERLINE, WIDTH};

use lang::key;

use crate::arch::{irq, ps2mouse};
use crate::block::Blk;
use crate::disk::{self, Drive};
use crate::compositor::{self, Pointer};
use crate::power::{restart, shut_down};
use crate::{fb, process, rtc, sched, sound};

pub mod carry;
mod control;
pub mod idle;
pub mod notes;
mod overview;
mod prefs;
pub mod shot;
mod size;
pub use prefs::{set_hardware, Hardware};
pub(crate) use size::driven;

/// Redraws at most this often (pointer moves are drawn at once).
pub(crate) const FRAME_MS: u64 = 16;
const CLOCK_MS: u64 = 1000;
/// jyu's window content: the cells, with a margin and a status line.
const PAD_X: i32 = 12;
const PAD_Y: i32 = 10;
const STATUS_H: i32 = 21;
const JYU_W: i32 = WIDTH as i32 * CELL_W + 2 * PAD_X;
const JYU_H: i32 = HEIGHT as i32 * CELL_H + 2 * PAD_Y + STATUS_H;
const PROMPT: &str = "jsh> ";
const TITLE: &str = "jyu — jsh";
/// Program windows: at most this many (their sizes: `Desktop::app_size`).
const MAX_APPS: usize = desktop::MAX_WINDOWS;
/// A window opened later than this after jsh started its program goes
/// behind the focused one: a background program cannot take the keys.
const FOCUS_MS: u64 = 3000;
/// What the menu opens.
const PAINT: &str = "/arcane/system/programs/paint.jx";
/// The browser.
const TABI: &str = "/arcane/system/programs/tabi.jx";
/// The file manager, from the menu, the taskbar and the menu's places.
const FILES: &str = "/arcane/system/programs/files.jx";
/// The text editor.
const EDIT: &str = "/arcane/system/programs/edit.jx";
/// Finds and installs applications.
const STORE: &str = "/arcane/system/programs/store.jx";
/// The music player, the monitor, the calculator and the camera.
const MUSIC: &str = "/arcane/system/programs/music.jx";
const MONITOR: &str = "/arcane/system/programs/monitor.jx";
const CALC: &str = "/arcane/system/programs/calc.jx";
const CAMERA: &str = "/arcane/system/programs/camera.jx";
const FIND: &str = "/arcane/system/programs/find.jx";
/// Firefox for arcane, when the disk has it: the browser opens it first.
const JIFOX: &str = "/arcane/linux/usr/bin/jifox";

/// A program's window.
struct App {
    task: u32,
    /// A Wayland client's window: the compositor draws it and gets its
    /// pointer, keys and closing.
    wl: bool,
    /// `None` once the user closed it.
    win: Option<u32>,
    w: i32,
    h: i32,
    /// w * h pixels in frames of their own (physical = virtual).
    pixels: u64,
    pages: u64,
    events: event::Queue,
}

/// The search was asked for: until its window is there, or this long, what is
/// typed waits for it.
const SEARCH_MS: u64 = 3000;

impl App {
    fn pixels(&self) -> &'static mut [Color] {
        // SAFETY: frames taken for this app until `free`.
        unsafe { core::slice::from_raw_parts_mut(self.pixels as *mut Color, (self.w * self.h) as usize) }
    }

    fn free(&self) {
        let frames = process::frames();
        for k in 0..self.pages {
            frames.free(self.pixels + k * PAGE);
        }
    }
}

/// A cell colour of jyu: the VGA colours, a little softer
/// (`jinxed::screen::PALETTE`), with arcane's red in the chosen accent.
fn colour(i: u8) -> Color {
    let i = i & 0xF;
    if i == jinxed::screen::ACCENT_INDEX {
        draw::accent()
    } else {
        jinxed::screen::PALETTE[i as usize]
    }
}

/// A screen in front of the desktop, that takes every key and click until
/// it lets the user in.
pub enum Gate {
    /// The account (`None`: its file is damaged and no one gets in).
    Login(Login, Option<Account>),
    /// arcane started from its USB stick: install it on one of the disks
    /// (the one the installer's disk step chose), or close the installer
    /// and use it as it is.
    Installer(Installer, &'static [Option<Blk>]),
}

/// The install, once the account step is done.
enum Run {
    None,
    /// Next poll, once step 3 is on the screen: make the account (slow on
    /// purpose) and start.
    Starting,
    Going(install::Job<'static, Drive, Drive>, u64),
}

/// In .bss, not in jinxed's image: set to `Run::None` by `init`.
static mut RUN: core::mem::MaybeUninit<Run> = core::mem::MaybeUninit::uninit();

fn run() -> &'static mut Run {
    // SAFETY: written by `init` before any `ui()` is Some, and only used
    // when it is.
    unsafe { (*addr_of_mut!(RUN)).assume_init_mut() }
}
/// Job steps per poll: a few hundred KiB, then the screen is drawn.
const STEPS_PER_POLL: usize = 32;

struct Ui {
    gate: Option<Gate>,
    /// The mouse button, as last seen while a gate is up.
    button: bool,
    desktop: Desktop,
    assets: Assets,
    mouse: ps2mouse::Pointer,
    /// The buttons but the left one that are down, and in which window each
    /// was pressed (0: none).
    others: (u8, [u32; 5]),
    /// The last window asked for had no room.
    full: bool,
    has_mouse: bool,
    jyu: Option<u32>,
    pointer_drawn: Rect,
    last_frame: u64,
    pending: Region,
    next_clock: u64,
    time: [u8; 5],
    date: [u8; 10],
    volume: u8,
    apps: [Option<App>; MAX_APPS],
    /// Keys for the search, and until when they are.
    for_search: (event::Queue, u64),
    /// Keys for jsh, from the menu and the icons ("cd /arcane/home\nls\n").
    typed: [u8; 64],
    typed_len: usize,
    typed_at: usize,
    /// The settings window and what it changes.
    prefs: prefs::Prefs,
    /// The text session: jyu alone on the screen, no desktop.
    text: bool,
    /// Late windows of foreground programs already let in front.
    late_front: desktop::LateFront,
    front: desktop::Front,
    /// The task `go jifox` started (0: none yet).
    browser: u32,
    /// The cell of jyu's window the button went down on, and what a drag
    /// from there chose.
    pressed: (usize, usize),
    chosen: Option<Selection>,
    /// What the power button or an empty battery asks, over the rest.
    power: Option<PowerBox>,
}

/// In .bss: `init` fills it and sets UI_SET.
static mut UI: core::mem::MaybeUninit<Ui> = core::mem::MaybeUninit::uninit();
static UI_SET: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// jyu's screen cells, and what the window shows of them (in frames of
/// their own, set by `init`).
static mut CELLS: *mut Cells = core::ptr::null_mut();
static mut SHOWN: *mut Cells = core::ptr::null_mut();
/// How many of them show: (rows, columns).
static mut GRID: (usize, usize) = (HEIGHT, WIDTH);
static mut CURSOR: (usize, usize) = (0, 0);
static mut CURSOR_SHOWN: (usize, usize) = (usize::MAX, 0);

fn cells() -> &'static Cells {
    // SAFETY: called with a `Ui`, which `init` makes after them; the console
    // writes them, never at the same time.
    unsafe { &*CELLS }
}

/// The cells changed since the last `poll`.
static NEW: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// A program wrote on jyu's screen: `poll` is to draw it soon.
pub fn cells_written() {
    if ui().is_some() && !NEW.swap(true, core::sync::atomic::Ordering::Relaxed) {
        sched::wake_jsh();
    }
}

/// What is chosen in jyu, on its way to the clipboard.
static mut CHOSEN: [u8; TEXT_MAX] = [0; TEXT_MAX];

/// The clipboard, zeros in .bss.
static mut CLIP: Clip = Clip::new();

pub fn clip() -> &'static mut Clip {
    // SAFETY: jinxed code is never interrupted by another task, and no one
    // keeps it across a switch.
    unsafe { &mut *addr_of_mut!(CLIP) }
}

fn ui() -> Option<&'static mut Ui> {
    if !UI_SET.load(core::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    // SAFETY: written once by `init` before UI_SET.
    unsafe { Some((*addr_of_mut!(UI)).assume_init_mut()) }
}

/// Switches to graphics if there is a framebuffer (`given` by arcane-boot,
/// or the adapter); `text` is the boot log so far. Returns (graphics on,
/// the PS/2 mouse's name). With graphics on, the boot log goes on in
/// `screen`: the VGA text buffer is gone. `text_only`: the text session
/// from the start (kumi's text mode), with no desktop.
pub fn init(
    frames: &mut FrameAllocator,
    ram: &[jinxed::memory::MemRegion],
    given: Option<jinxed::bootinfo::Framebuffer>,
    text: &Screen,
    gate: Option<Gate>,
    text_only: bool,
) -> (bool, &'static str) {
    let pages = (core::mem::size_of::<Cells>() as u64).div_ceil(PAGE);
    let (Some(cells), Some(shown)) = (frames.alloc_contiguous(pages), frames.alloc_contiguous(pages)) else { return (false, "none") };
    // SAFETY: fresh, identity-mapped frames nobody else has; a cell of zeros
    // is an empty one. The log is read before the adapter leaves text mode:
    // its memory is not the text any more then.
    unsafe {
        CELLS = cells as *mut Cells;
        SHOWN = shown as *mut Cells;
        core::ptr::write_bytes(SHOWN, 0, 1);
        text.copy_to(&mut *CELLS);
    }
    // UEFI's screen is there since the start of the boot.
    if !fb::active() && !fb::init(frames, ram, given) {
        frames.free_contiguous(cells, pages);
        frames.free_contiguous(shown, pages);
        return (false, "none");
    }
    let mouse = ps2mouse::init();
    let (has_mouse, name) = (!matches!(mouse, ps2mouse::Pointer::None), mouse.name());
    if has_mouse {
        crate::arch::intr::unmask(crate::arch::pic::MOUSE_IRQ);
    }
    let mut desktop = Desktop::new();
    read_launchers();
    // The taskbar as it was left.
    let mut saved = [0u8; jinxed::taskbar::FILE_MAX];
    if let Ok(n) = disk::files().read(jinxed::taskbar::PATH, 0, &mut saved) {
        desktop.set_bar(jinxed::taskbar::Config::parse(&saved[..n]));
    }
    desktop.can_lock = matches!(gate, Some(Gate::Login(_, Some(_))));
    let jyu = desktop.add(Owner::Jyu, Kind::Jyu, TITLE, JYU_W, JYU_H);
    if let Some(id) = jyu {
        desktop.set_sizable(id);
    }
    let now = rtc::now();
    let mut pending = Region::EMPTY;
    pending.add(Rect::new(0, 0, desktop::w(), desktop::h()));
    let ui = Ui {
        gate,
        button: false,
        desktop,
        assets: Assets::load(),
        mouse,
        others: (0, [0; 5]),
        full: false,
        has_mouse,
        jyu,
        pointer_drawn: Rect::EMPTY,
        last_frame: 0,
        pending,
        next_clock: 0,
        time: now.time(),
        date: now.date(),
        volume: sound::volume(),
        apps: [const { None }; MAX_APPS],
        for_search: (event::Queue::default(), 0),
        typed: [0; 64],
        typed_len: 0,
        typed_at: 0,
        prefs: prefs::Prefs::new(),
        text: text_only,
        late_front: desktop::LateFront::default(),
        front: desktop::Front::default(),
        browser: 0,
        pressed: (0, 0),
        chosen: None,
        power: None,
    };
    unsafe {
        (*addr_of_mut!(RUN)).write(Run::None);
        (*addr_of_mut!(UI)).write(ui);
    }
    UI_SET.store(true, core::sync::atomic::Ordering::Relaxed);
    if let Some(ui) = self::ui() {
        prefs::init(ui);
    }
    (true, name)
}

/// A USB or virtio mouse was found: show the pointer even with no PS/2
/// mouse.
pub fn mouse_plugged() {
    if let Some(ui) = ui() {
        ui.has_mouse = true;
    }
}

pub fn active() -> bool {
    ui().is_some() && fb::active()
}

/// Is there a desktop, not jyu alone?
pub fn desktop() -> bool {
    ui().is_some_and(|ui| !ui.text)
}

/// `go settings` in jsh: false where there is no desktop.
pub fn open_settings() -> bool {
    let ui = ui().filter(|ui| fb::active() && ui.gate.is_none() && !ui.text);
    ui.map(|ui| prefs::open(ui, None)).is_some()
}

/// jyu's screen in graphics mode: the RAM cells, with the next character
/// at `row, col`. Call once.
pub fn screen((row, col): (usize, usize)) -> Screen<'static> {
    // SAFETY: called once, after `init`; the console uses CELLS from now on
    // (and `poll` reads it, never at the same time).
    let mut s = Screen::sizable(unsafe { &mut *CELLS });
    s.set_position(row, col);
    s
}

/// The cursor moved (graphics mode).
pub fn cursor_at(row: usize, col: usize) {
    unsafe { *addr_of_mut!(CURSOR) = (row, col) };
    cells_written();
}

/// A key typed for jsh by the desktop, if any.
pub fn take_typed() -> Option<char> {
    let ui = ui()?;
    if ui.typed_at == ui.typed_len {
        return None;
    }
    let c = core::str::from_utf8(&ui.typed[ui.typed_at..ui.typed_len]).ok()?.chars().next()?;
    ui.typed_at += c.len_utf8();
    Some(c)
}

/// Queues `s` for jsh, after a Ctrl+C (byte 3) that drops what the user
/// had half typed. Nothing is queued unless all of it fits.
fn type_for_jsh(ui: &mut Ui, s: &str) {
    if ui.typed_at == ui.typed_len {
        ui.typed_at = 0;
        ui.typed_len = 0;
    }
    if ui.typed_len + 1 + s.len() > ui.typed.len() {
        return;
    }
    for &b in [3u8].iter().chain(s.as_bytes()) {
        ui.typed[ui.typed_len] = b;
        ui.typed_len += 1;
    }
    sched::wake_key();
}

/// The user started task `id` from the desktop, or from a program's window.
pub fn launched(id: u32) {
    if let Some(ui) = ui() {
        ui.late_front.launched(id);
    }
}

/// jsh started the program at `path` in the background, as task `id`.
pub fn started(id: u32, path: &str) {
    if let (Some(ui), JIFOX) = (ui(), path) {
        ui.browser = id;
    }
}

/// When `poll` wants to run again, merged with `other`.
pub fn next_due(other: Option<u64>) -> Option<u64> {
    let other = crate::backlight::next_due(crate::power::next_due(other));
    let Some(ui) = ui() else {
        return other;
    };
    let mut due = ui.next_clock;
    if !matches!(run(), Run::None) {
        due = 0;
    }
    if !ui.pending.is_empty() {
        due = due.min(ui.last_frame + FRAME_MS);
    }
    if NEW.load(core::sync::atomic::Ordering::Relaxed) {
        due = due.min(crate::console::held().unwrap_or(0).max(ui.last_frame + FRAME_MS));
    }
    let behind = (crate::gpu::behind() || crate::lx::drm::dying()).then(|| sched::now_ms() + 10);
    for t in [crate::intel::next_due(), compositor::next_due(), notes::next_due(ui), control::next_due(), behind].into_iter().flatten() {
        due = due.min(t);
    }
    Some(other.map_or(due, |o| o.min(due)))
}

/// Mouse, clock, jyu's cells, and drawing what changed.
pub fn poll() {
    crate::power::poll();
    crate::backlight::poll();
    crate::i2cbus::poll();
    let Some(ui) = ui() else {
        while irq::next_mouse_byte().is_some() || irq::next_packet().is_some() {}
        crate::suspend::poll();
        return;
    };
    let now = sched::now_ms();
    let mut moved = false;
    loop {
        let p = match irq::next_mouse_byte() {
            Some(b) => ui.mouse.feed(b, now),
            None => {
                let Some(p) = irq::next_packet().or_else(|| ui.mouse.owed()) else { break };
                Some(p)
            }
        };
        let Some(p) = p else { continue };
        let (x, y) = match p.at {
            Some((x, y)) => (across(x, desktop::w()), across(y, desktop::h())),
            None => (ui.desktop.pointer.0 + p.dx as i32, ui.desktop.pointer.1 + p.dy as i32),
        };
        moved = true;
        idle::touched();
        if ui.text {
            continue;
        }
        if ui.gate.is_some() || ui.power.is_some() {
            let (x, y) = (x.clamp(0, desktop::w() - 1), y.clamp(0, desktop::h() - 1));
            ui.desktop.pointer = (x, y);
            if let Some(b) = &mut ui.power {
                let answer = b.pointer(x, y, p.left);
                ui.button = p.left;
                power_answer(ui, answer);
                continue;
            }
            let pressed = p.left && !ui.button;
            ui.button = p.left;
            if pressed {
                gate_click(ui, x, y);
            }
            continue;
        }
        if p.left && !ui.button {
            ui.late_front.busy();
        }
        ui.button = p.left;
        if p.up {
            overview::open(ui);
        }
        if overview::pointer(ui, x, y, p.left) || control::pointer(ui, x, y, p.left) || notes::pointer(ui, x, y, p.left, p.dz as i32) {
            continue;
        }
        let action = ui.desktop.pointer(x, y, p.left, p.right, now);
        act(ui, action);
        other_buttons(ui, p.buttons() & !1);
        // A Linux program is told how far the fingers went, not of clicks.
        if let (Some((dx, dy)), Some((id, ..))) = (p.glide, ui.desktop.under()) {
            if is_wl(ui, id) {
                compositor::pointer(id, Pointer::Glide(dx as i32, dy as i32), 0, 0);
                continue;
            }
        }
        if p.dz != 0 {
            let action = ui.desktop.wheel(p.dz as i32);
            act(ui, action);
        }
        if let (true, Some((id, ..))) = (p.dh != 0, ui.desktop.under()) {
            compositor::pointer(id, Pointer::Wheel(p.dh as i32, true), 0, 0);
        }
    }
    size::poll(ui, now);
    look_front(ui);
    if now >= ui.next_clock {
        ui.next_clock = now + CLOCK_MS;
        prefs::each_second(ui);
        let utc = rtc::utc();
        let t = jinxed::region::local(jinxed::region::zone(), utc);
        if let Some(Gate::Installer(i, _)) = &mut ui.gate {
            i.set_time(utc);
        }
        if t.time() != ui.time || t.date() != ui.date {
            ui.time = t.time();
            ui.date = t.date();
            let r = ui.desktop.clock_rect();
            ui.desktop.damage_above(r);
            prefs::tick(ui);
            if let Some(Gate::Installer(..)) = ui.gate {
                ui.desktop.damage(installer::area());
            }
        }
    }
    if let Some((true, answer)) = ui.power.as_mut().map(|b| b.tick(now)) {
        ui.desktop.damage(powerbox::area());
        power_answer(ui, answer);
    }
    if sound::volume() != ui.volume {
        ui.volume = sound::volume();
        let r = ui.desktop.volume_rect();
        ui.desktop.damage_above(r);
    }
    if launchers::take_changed() {
        read_launchers();
        if ui.desktop.listed_changed() {
            save_taskbar(ui);
        }
    }
    install_step(ui);
    if jinxed::taskbar::say_records(crate::camera::seen()) {
        // The bar may come out of hiding for it, over whatever is there.
        ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
    }
    notes::poll(ui, now);
    control::poll(ui, now);
    idle::poll(ui);
    compositor::poll(now);
    let shown = ui.gate.is_none() && ui.power.is_none();
    compositor::focus(if shown { ui.desktop.focused() } else { None });
    crate::lx::tty::focus(shown && (ui.text || ui.jyu.is_some() && ui.desktop.focused() == ui.jyu));
    // At most once a frame: a program may write much faster than that.
    if now >= ui.last_frame + FRAME_MS && crate::console::held().is_none() {
        NEW.store(false, core::sync::atomic::Ordering::Relaxed);
        cells_changed(ui);
    }
    if let (Some(id), Some(title)) = (ui.jyu, crate::console::vt().take_title()) {
        ui.desktop.set_title(id, if title.is_empty() { TITLE } else { title });
    }
    let damage = ui.desktop.take_damage();
    let cells = ui.desktop.take_cells();
    if let Some(k) = &ui.assets.kit {
        k.follow(&mut ui.desktop);
    }
    damage.iter().chain(cells.iter()).for_each(|r| ui.pending.add(r));
    let mut copy = Region::EMPTY;
    if !ui.pending.is_empty() && now >= ui.last_frame + FRAME_MS {
        let parts = core::mem::replace(&mut ui.pending, Region::EMPTY);
        // Those that are the same part once grown are drawn once.
        let mut grown = Region::EMPTY;
        parts.iter().for_each(|r| grown.add(grow(ui, r)));
        for r in grown.iter() {
            let r = grow(ui, r);
            let parts = ui.desktop.parts(r, |r| grow(ui, r), |w| ui.assets.glass().is_some_and(|k| k.keeps(w)));
            parts.into_iter().filter(|p| !p.is_empty()).for_each(|p| render(ui, p));
            copy.add(r);
        }
        ui.last_frame = now;
    }
    let (px, py) = ui.desktop.pointer;
    let pointer = Rect::new(px, py, POINTER_W, POINTER_H);
    if moved || !copy.is_empty() || ui.pointer_drawn.is_empty() {
        if pointer != ui.pointer_drawn {
            // Apart: together with a change far from it, nearly the whole
            // screen.
            fb::present(ui.pointer_drawn);
        }
        fb::present_all(&copy);
        let at = (ui.has_mouse && !ui.text).then_some((px, py));
        if !fb::pointer(at) && at.is_some() {
            ui.pointer_drawn = pointer;
        }
    }
    if ui.pending.is_empty() {
        control::drawn();
    }
    // Last: what it does to the desktop is seen at the next poll.
    crate::suspend::poll();
}

/// A tablet's place (0 to 0xFFFF) on a screen of `size` pixels.
fn across(v: u16, size: i32) -> i32 {
    (v as i64 * (size as i64 - 1) / 0xFFFF) as i32
}

/// The buttons but the left one, `now` the ones down: for Linux programs'
/// windows; the right one for arcane's too. One let go of is told to the
/// window it was pressed in.
fn other_buttons(ui: &mut Ui, now: u8) {
    for n in 1..5u8 {
        let bit = 1 << n;
        if (ui.others.0 ^ now) & bit == 0 {
            continue;
        }
        let under = ui.desktop.under();
        if now & bit == 0 {
            let (x, y) = under.filter(|u| u.0 == ui.others.1[n as usize]).map_or((0, 0), |u| (u.1, u.2));
            compositor::pointer(ui.others.1[n as usize], Pointer::Button(n, false), x, y);
        } else if let Some(app) = under.filter(|_| n == 1).and_then(|u| ui.apps.iter_mut().flatten().find(|a| a.win == Some(u.0) && !a.wl)) {
            let (id, x, y) = under.unwrap_or_default();
            app.events.push(event::at(event::MENU, x, y));
            ui.desktop.raise(id);
            // Letting go of it is nothing for the program.
            ui.others.1[n as usize] = id;
        } else if let Some((id, x, y)) = under.filter(|u| is_wl(ui, u.0)) {
            ui.others.1[n as usize] = id;
            ui.desktop.raise(id);
            compositor::pointer(id, Pointer::Button(n, true), x, y);
        } else {
            // Of no use here: letting go of it is not either.
            ui.others.1[n as usize] = 0;
        }
        ui.others.0 ^= bit;
    }
}

/// Marks the cells that changed since they were drawn.
fn cells_changed(ui: &mut Ui) {
    let Some(id) = ui.jyu else { return };
    // SAFETY: only used here and in `set_grid`, in short pieces.
    let (cells, shown) = (cells(), unsafe { &mut *SHOWN });
    let (rows, cols) = grid();
    let mut changed = Rect::EMPTY;
    for row in 0..rows {
        let line = row * MAX_COLS;
        let Some(first) = (0..cols).find(|&c| cells[line + c] != shown[line + c]) else { continue };
        let last = (first..cols).rev().find(|&c| cells[line + c] != shown[line + c]).unwrap();
        changed = changed.union(cell_rect(row, first, last - first + 1));
        shown[line..line + cols].copy_from_slice(&cells[line..line + cols]);
        if ui.chosen.is_some_and(|s| (first..=last).any(|c| s.has(row, c))) {
            // Other text is there now.
            choose(ui, None);
        }
    }
    let (cursor, cursor_shown) = unsafe { (*addr_of_mut!(CURSOR), &mut *addr_of_mut!(CURSOR_SHOWN)) };
    if cursor != *cursor_shown {
        if cursor_shown.0 < rows {
            changed = changed.union(cell_rect(cursor_shown.0, cursor_shown.1.min(cols - 1), 1));
        }
        changed = changed.union(cell_rect(cursor.0.min(rows - 1), cursor.1.min(cols - 1), 1));
        *cursor_shown = cursor;
    }
    if changed.is_empty() {
        return;
    }
    if ui.text {
        // In the text session the cells are on the screen, k times larger.
        let (k, o) = text_frame();
        let cells = changed.offset(-PAD_X, -PAD_Y);
        ui.desktop.damage(Rect::new(o.x + cells.x * k, o.y + cells.y * k, cells.w * k, cells.h * k));
    } else {
        ui.desktop.content_changed(id, changed);
    }
}

/// The text session's cells on the screen: how much larger, and where.
fn text_frame() -> (i32, Rect) {
    let (rows, cols) = grid();
    let (cw, ch) = (cols as i32 * CELL_W, rows as i32 * CELL_H);
    let k = if desktop::w() >= 2 * cw && desktop::h() >= 2 * ch { 2 } else { 1 };
    (k, Rect::new((desktop::w() - k * cw) / 2, (desktop::h() - k * ch) / 2, k * cw, k * ch))
}

/// The text session: jyu's cells on a black screen.
fn text_screen(c: &mut Canvas, a: &Assets) {
    let (rows, cols) = grid();
    let clip = c.clip();
    c.fill(clip, 0);
    let (k, o) = text_frame();
    let cells = cells();
    let (cw, ch) = (CELL_W * k, CELL_H * k);
    for row in 0..rows {
        let y = o.y + row as i32 * ch;
        if y >= clip.bottom() || y + ch <= clip.y {
            continue;
        }
        for col in 0..cols {
            let x = o.x + col as i32 * cw;
            if x >= clip.right() || x + cw <= clip.x {
                continue;
            }
            let cell = &cells[row * MAX_COLS + col];
            draw_cell(c, a, (x, y), k, cell, cell.colours(colour));
        }
    }
    let (row, col) = unsafe { *addr_of_mut!(CURSOR) };
    if row < rows && col < cols {
        draw_cursor(c, a, (o.x + col as i32 * cw, o.y + row as i32 * ch), k, &cells[row * MAX_COLS + col]);
    }
}

/// `cell` at `x, y`, `k` times as large, in the colours `fg` and `bg`.
fn draw_cell(c: &mut Canvas, a: &Assets, (x, y): (i32, i32), k: i32, cell: &Cell, (fg, bg): (Color, Color)) {
    // On glass, black is what is behind.
    if bg != 0 || a.glass().is_none() {
        c.fill(Rect::new(x, y, CELL_W * k, CELL_H * k), bg);
    }
    if cell.ch() == ' ' && !cell.has(UNDERLINE | STRIKE) {
        return;
    }
    let glyph = Mask { w: CELL_W as usize, h: CELL_H as usize, a: &a.font.cell(cell) };
    if k == 2 {
        c.mask_2x(x, y, &glyph, fg, 255);
    } else {
        c.mask(x, y, &glyph, fg, 255);
    }
}

/// The cursor on `cell`, in the shape the program asked for.
fn draw_cursor(c: &mut Canvas, a: &Assets, (x, y): (i32, i32), k: i32, cell: &Cell) {
    match crate::console::vt().shape {
        Shape::Underline => c.fill(Rect::new(x, y + (CELL_H - 3) * k, CELL_W * k, 2 * k), 0xffffff),
        Shape::Bar => c.fill(Rect::new(x, y, 2 * k, CELL_H * k), 0xffffff),
        Shape::Block => {
            let (fg, bg) = cell.colours(colour);
            draw_cell(c, a, (x, y), k, cell, if bg == 0xffffff { (bg, fg) } else { (bg, 0xffffff) });
        }
    }
}

fn grid() -> (usize, usize) {
    // SAFETY: only read and written in short pieces of jinxed's own code.
    unsafe { *addr_of_mut!(GRID) }
}

/// jyu shows `rows` x `cols` cells from now on.
fn set_grid(rows: usize, cols: usize) {
    let (rows, cols) = (rows.min(MAX_ROWS), cols.min(MAX_COLS));
    crate::console::resize(rows, cols);
    unsafe {
        *addr_of_mut!(GRID) = (rows, cols);
        (*SHOWN).fill(Cell::BLANK);
    }
    crate::lx::tty::resized();
}

/// Cells `col..col + n` of `row`, in content coordinates.
fn cell_rect(row: usize, col: usize, n: usize) -> Rect {
    Rect::new(PAD_X + col as i32 * CELL_W, PAD_Y + row as i32 * CELL_H, n as i32 * CELL_W, CELL_H)
}

/// The cell (row, column) at `x, y` of jyu's content, or the nearest.
fn cell_at(x: i32, y: i32) -> (usize, usize) {
    let of = |v: i32, size: i32, n: usize| ((v / size).max(0) as usize).min(n - 1);
    (of(y - PAD_Y, CELL_H, grid().0), of(x - PAD_X, CELL_W, grid().1))
}

/// `r` with all that is to be drawn with it.
fn grow(ui: &Ui, r: Rect) -> Rect {
    let Some(k) = ui.assets.glass().filter(|_| !ui.text) else { return r };
    let sheet = match &ui.gate {
        Some(Gate::Login(..)) => login::area(),
        Some(Gate::Installer(..)) => installer::area(),
        None => return ui.desktop.grow(r, &notes::panes(&ui.desktop), |w| k.keeps(w), |r| k.lays(r)),
    };
    // Programs go on behind it, and it is glass too.
    if k.lays(sheet) || sheet.intersect(r).is_empty() { r } else { r.union(sheet) }
}

fn render(ui: &mut Ui, r: Rect) {
    let mut back = fb::back();
    back.set_clip(r);
    render_below(ui, &mut back);
    if let Some(b) = &ui.power {
        back.set_clip(r);
        b.draw(&mut back, &ui.assets);
    }
}

fn render_below(ui: &mut Ui, back: &mut Canvas) {
    let (news, list) = notes::news();
    let date = lang::date(ui.date);
    let status = Status {
        time: core::str::from_utf8(&ui.time).unwrap_or("--:--"),
        date: core::str::from_utf8(&date).unwrap_or(""),
        volume: ui.volume,
        news,
        list,
        control: control::is_open(),
    };
    if ui.text {
        text_screen(back, &ui.assets);
        return;
    }
    match &ui.gate {
        Some(Gate::Login(l, _)) => {
            login::draw(back, &ui.assets, l);
            // One that recorded before it was locked goes on.
            jinxed::taskbar::draw_signs(back, &ui.desktop.layout().signs);
            return;
        }
        Some(Gate::Installer(i, _)) => {
            installer::draw(back, &ui.assets, i);
            return;
        }
        None => {}
    }
    let (me, assets) = (&*ui, &ui.assets);
    let clip = back.clip();
    if assets.glass().is_some_and(|k| notes::panes(&ui.desktop).iter().any(|&p| k.lays(p) && p.intersect(clip) == clip)) {
        // All of it is on glass that is kept.
    } else if overview::is_open() {
        overview::draw(back, &ui.desktop);
    } else {
        draw::draw(back, &ui.desktop, assets, &status, &mut |w, c| content(me, w, c));
    }
    notes::draw(back, assets, &ui.desktop);
    control::draw(back, assets, &ui.desktop);
    carry::draw(back, assets, &ui.desktop);
}

fn jyu_content(c: &mut Canvas, w: &Window, a: &Assets, focused: bool, chosen: Option<Selection>) {
    let (rows, cols) = grid();
    let origin = w.content();
    let clip = c.clip();
    let cells = cells();
    let local = clip.offset(-origin.x, -origin.y);
    let in_rows = ((local.y - PAD_Y).max(0) / CELL_H) as usize..(((local.bottom() - PAD_Y + CELL_H - 1) / CELL_H).max(0) as usize).min(rows);
    let in_cols = ((local.x - PAD_X).max(0) / CELL_W) as usize..(((local.right() - PAD_X + CELL_W - 1) / CELL_W).max(0) as usize).min(cols);
    for row in in_rows {
        let line = &cells[row * MAX_COLS..(row + 1) * MAX_COLS];
        let prompt = line.iter().take(PROMPT.len()).map(Cell::ch).eq(PROMPT.chars());
        for col in in_cols.clone() {
            let cell = &line[col];
            let x = origin.x + PAD_X + col as i32 * CELL_W;
            let y = origin.y + PAD_Y + row as i32 * CELL_H;
            let (mut fg, mut bg) = cell.colours(colour);
            if prompt && col < PROMPT.len() && (cell.fg, cell.bg) == (Colour::DEFAULT, Colour::DEFAULT) {
                fg = 0x8f8f8f;
            }
            if chosen.is_some_and(|s| s.has(row, col)) {
                (bg, fg) = (draw::HOVER, draw::BLACK);
            }
            draw_cell(c, a, (x, y), 1, cell, (fg, bg));
        }
    }
    let (row, col) = unsafe { *addr_of_mut!(CURSOR) };
    if focused && row < rows && col < cols {
        let x = origin.x + PAD_X + col as i32 * CELL_W;
        let y = origin.y + PAD_Y + row as i32 * CELL_H;
        draw_cursor(c, a, (x, y), 1, &cells[row * MAX_COLS + col]);
    }
    // The status line.
    let sy = origin.bottom() - STATUS_H;
    let grey = if a.glass().is_some() {
        draw::liquid::line(c, Rect::new(origin.x, sy, origin.w, 1));
        0xb4bed6
    } else {
        c.fill(Rect::new(origin.x, sy, origin.w, 1), 0x333333);
        0x8a8a8a
    };
    c.text(origin.x + 8, sy + 3, "jinxed · jsh", grey, &a.font);
    use core::fmt::Write;
    let mut size = jinxed::settings::draw::Buf::<12>::new();
    let _ = write!(size, "{cols}x{rows}");
    c.text(origin.right() - 8 - size.as_str().len() as i32 * CELL_W, sy + 3, size.as_str(), grey, &a.font);
}

/// What is in window `w`.
fn content(ui: &Ui, w: &Window, c: &mut Canvas) {
    if Some(w.id) == ui.jyu {
        jyu_content(c, w, &ui.assets, ui.desktop.focused() == Some(w.id), ui.chosen);
    } else if Some(w.id) == ui.prefs.win {
        prefs::draw(ui, c, w.content());
    } else if let Some(app) = ui.apps.iter().flatten().find(|a| a.win == Some(w.id)) {
        let r = w.content();
        if w.clear {
            c.image_over(r.x, r.y, app.w, app.h, app.pixels());
        } else {
            c.image(r.x, r.y, app.w, app.h, app.pixels());
        }
    }
}

/// What is chosen in jyu's window is now `s`.
fn choose(ui: &mut Ui, s: Option<Selection>) {
    if ui.chosen != s {
        ui.chosen = s;
        if let Some(id) = ui.jyu {
            ui.desktop.content_changed(id, Rect::new(0, 0, desktop::w(), desktop::h()));
        }
    }
}

/// Is a program kept apart in the group of `task`?
fn is_apart(task: u32) -> bool {
    let mut any = false;
    if let Some(group) = sched::group_of(task) {
        sched::each_in_group(group, |slot, _, _| any |= crate::lx::answered_by(slot) != 0);
    }
    any
}

/// Is `task` what a Linux program had started on its bus, to ask the user
/// something?
fn is_question(task: u32) -> bool {
    sched::slot_of(task).is_some_and(|s| crate::lx::bus::serves(sched::parent_id(s)))
}

/// Looks which window has the keys: before what the user does goes to it,
/// and whenever a program changes its windows.
fn look_front(ui: &mut Ui) {
    let win = ui.desktop.focused();
    if ui.front.has(win) {
        return;
    }
    let apart = win.and_then(|_| ui.apps.iter().flatten().find(|a| a.win == win)).is_some_and(|a| is_apart(a.task) || is_question(a.task));
    if let Some(win) = win {
        notes::window_seen(win);
    }
    ui.front.is(win, apart, sched::now_ms());
}

fn act(ui: &mut Ui, action: Action) {
    look_front(ui);
    match action {
        Action::None => {}
        // A button pressed as the window came up is not an answer.
        Action::Click { id, .. } if Some(id) != ui.jyu && !is_wl(ui, id) && ui.front.too_soon(sched::now_ms()) => {}
        Action::Click { id, x, y } | Action::DragTo { id, x, y } | Action::Release { id, x, y } | Action::Move { id, x, y } if Some(id) == ui.jyu => {
            let at = cell_at(x, y);
            let what = match action {
                Action::Click { .. } => Point::Down,
                Action::DragTo { .. } => Point::Drag,
                Action::Release { .. } => Point::Up,
                _ => Point::Move,
            };
            if crate::lx::tty::point(what, at) {
                if what == Point::Down {
                    choose(ui, None);
                }
            } else if matches!(what, Point::Up | Point::Move) {
            } else if let Action::Click { .. } = action {
                ui.pressed = at;
                choose(ui, None);
            } else if ui.chosen.is_some() || at != ui.pressed {
                choose(ui, Some(Selection { from: ui.pressed, to: at }));
            }
        }
        Action::Click { id, x, y } | Action::DragTo { id, x, y } if ui.prefs.win == Some(id) => {
            prefs::pointer(ui, x, y, matches!(action, Action::DragTo { .. }));
        }
        Action::Click { id, x, y } | Action::DragTo { id, x, y } | Action::Release { id, x, y } | Action::Move { id, x, y } if is_wl(ui, id) => {
            let what = match action {
                Action::Click { .. } => Pointer::Button(0, true),
                Action::Release { .. } => Pointer::Button(0, false),
                _ => Pointer::Move,
            };
            compositor::pointer(id, what, x, y);
        }
        Action::Over(at) => carry::over(ui, at),
        Action::Drop(at, item) => carry::drop_at(ui, at, item),
        Action::Wheel { id, dz } if is_wl(ui, id) => compositor::pointer(id, Pointer::Wheel(dz, false), 0, 0),
        Action::Close(id) if is_wl(ui, id) => compositor::close(id),
        Action::Click { id, x, y } | Action::DragTo { id, x, y } | Action::Release { id, x, y } => {
            let kind = match action {
                Action::Click { .. } => event::CLICK,
                Action::DragTo { .. } => event::DRAG,
                _ => event::RELEASE,
            };
            if let Some(app) = app_of_window(ui, id) {
                let held = event::held(jinxed::keyboard::shift(), jinxed::keyboard::ctrl());
                if let Some(held) = held.filter(|_| kind == event::CLICK) {
                    app.events.push(held);
                }
                // A lost release leaves the program drawing, or dragging.
                if kind == event::RELEASE {
                    app.events.push_sure(event::at(kind, x, y));
                } else {
                    app.events.push(event::at(kind, x, y));
                }
            }
        }
        Action::Move { id, x, y } => {
            if let Some(app) = app_of_window(ui, id) {
                app.events.push_move(event::at(event::MOVE, x, y));
            }
        }
        Action::Wheel { id, dz } if Some(id) == ui.jyu => {
            let (px, py) = ui.desktop.pointer;
            let o = ui.desktop.get(id).map_or(Rect::EMPTY, |w| w.content());
            let at = cell_at(px - o.x, py - o.y);
            if !crate::lx::tty::point(Point::Wheel(dz < 0), at) {
                crate::console::look_back(-3 * dz as isize);
            }
        }
        Action::Wheel { id, dz } => {
            if let Some(app) = app_of_window(ui, id) {
                app.events.push(event::wheel(dz));
            }
        }
        Action::Close(id) if prefs::closed(ui, id) => {}
        Action::Close(id) => {
            ui.desktop.remove(id);
            notes::window_seen(id);
            if Some(id) == ui.jyu {
                ui.jyu = None;
            }
            if let Some(app) = app_of_window(ui, id) {
                app.win = None;
                app.events.push_sure(event::close());
            }
        }
        Action::Size { id, w, h, full } => {
            if Some(id) == ui.jyu {
                choose(ui, None);
                ui.desktop.resize(id, w, h);
                set_grid(((h - 2 * PAD_Y - STATUS_H) / CELL_H) as usize, ((w - 2 * PAD_X) / CELL_W) as usize);
            } else if is_wl(ui, id) {
                crate::compositor::size(id, w, h, full);
            } else if let Some(app) = app_of_window(ui, id) {
                app.events.push_sure(event::at(event::SIZE, w, h));
            }
        }
        Action::Open(Item::Jyu) => open_jyu(ui),
        Action::Open(Item::Paint) => _ = launch(PAINT, ""),
        Action::Open(Item::Browser) => {
            if crate::process::Files::size(disk::files(), JIFOX).is_some() {
                // Already running (one profile, so only one): its window.
                if sched::group_of(ui.browser).is_some() {
                    if let Some(win) = ui.apps.iter().flatten().filter(|a| sched::group_of(a.task) == Some(ui.browser)).find_map(|a| a.win) {
                        ui.desktop.raise(win);
                    }
                    return;
                }
                open_jyu(ui);
                type_for_jsh(ui, "go /arcane/linux/usr/bin/jifox\n");
                return;
            }
            // Not on this disk (yet): nothing opens.
            if crate::process::Files::size(disk::files(), TABI).is_none() {
                crate::serial::write_str("tabi: not installed\n");
                return;
            }
            launch(TABI, "");
        }
        Action::Open(Item::Files | Item::Home) => _ = launch(FILES, "/arcane/home"),
        Action::Open(Item::System) => _ = launch(FILES, "/arcane/system"),
        Action::Open(Item::Settings) => prefs::open(ui, None),
        Action::Settings(section) => prefs::open(ui, Some(section)),
        Action::Open(Item::Edit) => _ = launch(EDIT, ""),
        Action::Open(Item::Store) => _ = launch(STORE, ""),
        Action::Open(Item::Music) => _ = launch(MUSIC, ""),
        Action::Open(Item::Monitor) => _ = launch(MONITOR, ""),
        Action::Open(Item::Calc) => _ = launch(CALC, ""),
        Action::Open(Item::Camera) => _ = launch(CAMERA, ""),
        Action::Open(Item::Listed(i)) => {
            if let Some((program, args)) = launchers::run(i) {
                launch(program, args);
            }
        }
        Action::Overview => overview::open(ui),
        Action::TaskbarChanged => save_taskbar(ui),
        Action::Lock => lock(ui),
        Action::Suspend => crate::suspend::ask(),
        Action::Restart => restart(),
        Action::ShutDown => {
            shut_down();
            open_jyu(ui);
            crate::console::program_write("shut down: not supported on this machine\n");
        }
    }
}

fn save_taskbar(ui: &Ui) {
    let mut out = [0u8; jinxed::taskbar::FILE_MAX];
    let n = ui.desktop.bar.write(&mut out);
    if disk::files().write(jinxed::taskbar::PATH, &out[..n]).is_err() {
        crate::console::program_write("taskbar: settings not saved\n");
    }
}

/// What `/arcane/menu` lists.
fn read_launchers() {
    // At the start the taskbar is read after this: its file says what is
    // pinned.
    let mut bar = [0u8; jinxed::taskbar::FILE_MAX];
    let n = disk::files().read(jinxed::taskbar::PATH, 0, &mut bar).unwrap_or(0);
    launchers::reload(
        |id| bar[..n].split(u8::is_ascii_whitespace).any(|w| w == id.as_bytes()),
        |each| {
            let _ = process::Files::list(disk::files(), launchers::FOLDER, &mut |name, folder| {
                if !folder {
                    each(name);
                }
            });
        },
        |path, buf| disk::files().read(path, 0, buf).ok(),
    );
}

/// Syscall `open_item(what)`: what the menu has by that name, or a page of the
/// settings, as if the user had clicked it there.
pub fn open_item(what: &str) -> bool {
    let Some(ui) = ui() else { return false };
    let page = what.strip_prefix("settings/").map(|n| n.parse().ok().and_then(|n: usize| jinxed::settings::SECTIONS.get(n)));
    let action = match page {
        Some(page) => page.map(|p| Action::Settings(p.0)),
        None => jinxed::taskbar::app_named(what).map(Action::Open),
    };
    action.map(|a| act(ui, a)).is_some()
}

/// Super+Space: the search, with `first` typed; again, it goes.
fn find(ui: &mut Ui, first: Option<char>) {
    let there = ui.desktop.windows().find(|w| w.kind == Kind::Find).map(|w| w.id);
    let had_keys = there.is_some() && there == ui.desktop.focused();
    while ui.desktop.menu_open || ui.desktop.popup.is_some() {
        ui.desktop.dismiss();
    }
    if let Some(id) = there {
        act(ui, Action::Close(id));
    }
    if (!had_keys || first.is_some()) && launch(FIND, "") {
        ui.for_search = (event::Queue::default(), sched::now_ms() + SEARCH_MS);
        if let Some(c) = first {
            ui.for_search.0.push(event::key(Key::Char(c), false, false));
        }
    }
}

/// Starts a program from the menu or the taskbar, without jsh: it may be
/// waiting for another one. False if it did not start.
fn launch(program: &str, args: &str) -> bool {
    let started = process::launch(program, args).is_some();
    if !started {
        crate::console::program_write("desktop: cannot start ");
        crate::console::program_write(program);
        crate::console::program_write("\n");
    }
    started
}

fn open_jyu(ui: &mut Ui) {
    match ui.jyu {
        Some(id) => ui.desktop.raise(id),
        None => {
            ui.jyu = ui.desktop.add(Owner::Jyu, Kind::Jyu, TITLE, JYU_W, JYU_H);
            if let Some(id) = ui.jyu {
                ui.desktop.set_sizable(id);
            }
            set_grid(HEIGHT, WIDTH);
        }
    }
}

fn app_of_window(ui: &mut Ui, id: u32) -> Option<&mut App> {
    ui.apps.iter_mut().flatten().find(|a| a.win == Some(id))
}

fn app_of_task(ui: &mut Ui, task: u32) -> Option<&mut App> {
    ui.apps.iter_mut().flatten().find(|a| a.task == task && !a.wl)
}

fn is_wl(ui: &Ui, id: u32) -> bool {
    ui.apps.iter().flatten().any(|a| a.wl && a.win == Some(id))
}

/// Pixels for a `w` x `h` window: frames of its own, black.
fn pixels_for(w: i32, h: i32) -> Option<(u64, u64)> {
    let pages = ((w * h * 4) as u64).div_ceil(PAGE);
    let pixels = process::frames().alloc_contiguous(pages)?;
    // SAFETY: frames just taken (physical = virtual).
    unsafe { core::ptr::write_bytes(pixels as *mut u8, 0, (pages * PAGE) as usize) };
    Some((pixels, pages))
}

/// Does a new window of `task` come in front? Yes for a program just
/// started; another window of the program with the keys (a dialog); and
/// once, while jyu has the focus, for the one jsh waits for, or Firefox:
/// Wine's windows and its come long after they start. And what the user
/// started from the desktop, if they wait for it.
///
/// Never one of a program kept apart over the question it asked.
fn comes_in_front(ui: &mut Ui, task: u32) -> bool {
    let win = ui.desktop.focused();
    let app = win.and_then(|_| ui.apps.iter().flatten().find(|a| a.win == win));
    let with = app.and_then(|a| sched::group_of(a.task));
    let apart = sched::slot_of(task).is_some_and(|s| crate::lx::answered_by(s) != 0);
    if apart && with == sched::group_of(task) && app.is_some_and(|a| !a.wl) {
        return false;
    }
    let jyu_focused = win.and_then(|f| ui.desktop.get(f)).is_some_and(|w| w.owner == Owner::Jyu);
    let waited = sched::jsh_foreground_group(task).or(sched::group_of(task).filter(|&g| g == ui.browser));
    sched::started_by_jsh_within(task, FOCUS_MS)
        || (with.is_some() && with == sched::group_of(task))
        || sched::group_of(task).is_some_and(|g| ui.late_front.awaited(g))
        || waited.is_some_and(|g| ui.late_front.allow(g, jyu_focused))
}

/// A window of a program started from a launcher is that launcher's.
fn listed_kind(task: u32) -> Kind {
    sched::group_of(task).and_then(launchers::of_group).map_or(Kind::App, Kind::Listed)
}

/// Where the next window's program goes; if there is no place the user is
/// told, as nothing would show else.
fn room(ui: &mut Ui) -> Option<usize> {
    let slot = ui.apps.iter().position(|a| a.is_none()).filter(|_| ui.desktop.windows().count() < desktop::MAX_WINDOWS);
    // Said once, until there is room again: a program may go on asking.
    if !core::mem::replace(&mut ui.full, slot.is_none()) && slot.is_none() {
        notes::own(key!("too many windows are open"), key!("close one first"), "");
    }
    slot
}

/// A Wayland client of task `task` maps a toplevel of `w` x `h`: its
/// window's id (made to fit the screen; `wl_show` tells the size).
pub fn wl_open(task: u32, title: &str, w: i32, h: i32) -> Option<u32> {
    let ui = ui()?;
    let title = if reserved_title(title) || title.trim().is_empty() { "app" } else { title };
    let slot = room(ui)?;
    let (w, h) = ui.desktop.app_size(w.clamp(desktop::APP_MIN_W, desktop::APP_MAX_W) as i64, h.clamp(desktop::APP_MIN_H, desktop::APP_MAX_H) as i64)?;
    let (pixels, pages) = pixels_for(w, h)?;
    let added = if comes_in_front(ui, task) {
        ui.desktop.add(Owner::Task(task), listed_kind(task), title, w, h)
    } else {
        ui.desktop.add_behind(Owner::Task(task), listed_kind(task), title, w, h)
    };
    let Some(win) = added else {
        let frames = process::frames();
        for k in 0..pages {
            frames.free(pixels + k * PAGE);
        }
        return None;
    };
    ui.desktop.set_sizable(win);
    ui.apps[slot] = Some(App { task, wl: true, win: Some(win), w, h, pixels, pages, events: event::Queue::default() });
    look_front(ui);
    Some(win)
}

/// A Wayland window goes (unmapped, or its client ended).
pub fn wl_close(win: u32) {
    let Some(ui) = ui() else { return };
    for slot in ui.apps.iter_mut() {
        if matches!(slot, Some(a) if a.wl && a.win == Some(win)) {
            let app = slot.take().unwrap();
            ui.desktop.remove(win);
            app.free();
        }
    }
    look_front(ui);
}

pub fn wl_retitle(win: u32, title: &str) {
    let Some(ui) = ui() else { return };
    if is_wl(ui, win) && !reserved_title(title) && !title.trim().is_empty() {
        ui.desktop.set_title(win, title);
    }
}

/// A Wayland window's new content: `view`'s pixels (ARGB or XRGB, 4
/// bytes each), copied out of the client's memfd where they changed
/// (`dirty`). The window takes the buffer's size as far as the screen
/// allows; what does not fit is cut.
pub fn wl_show(win: u32, w: i32, h: i32, layers: &[jinxed::wl::server::Layer], mut dirty: Rect) -> bool {
    let Some(ui) = ui() else { return false };
    let Some(slot) = ui.apps.iter().position(|a| matches!(a, Some(a) if a.wl && a.win == Some(win))) else { return false };
    let app = ui.apps[slot].as_mut().unwrap();
    if (w, h) != (app.w, app.h) && w > 0 && h > 0 {
        let (w, h) = ui.desktop.fit(w, h);
        if (w, h) != (app.w, app.h) {
            let Some((pixels, pages)) = pixels_for(w, h) else { return false };
            ui.desktop.resize(win, w, h);
            app.free();
            (app.pixels, app.pages, app.w, app.h) = (pixels, pages, w, h);
            dirty = Rect::new(0, 0, w, h);
        }
    }
    let (aw, ah) = (app.w, app.h);
    let dirty = dirty.intersect(Rect::new(0, 0, aw, ah));
    let px = app.pixels();
    for y in dirty.y..dirty.bottom() {
        let at = (y * aw + dirty.x) as usize;
        px[at..at + dirty.w as usize].fill(0);
    }
    for (i, l) in layers.iter().enumerate() {
        // Blended on black, a pixel is itself: the first one is copied.
        let blend = i > 0 && l.view.format == jinxed::wl::proto::wl_shm::FORMAT_ARGB8888;
        draw_layer(px, aw, dirty, l, blend);
    }
    ui.desktop.content_changed(win, dirty);
    true
}

/// The first size offered to a Wayland window: most of the screen.
pub fn wl_first_size() -> (i32, i32) {
    ui().and_then(|ui| ui.desktop.app_size(jinxed::desktop::APP_MAX_W as i64, jinxed::desktop::APP_MAX_H as i64)).unwrap_or((0, 0))
}

/// One layer's pixels onto a window's (lines of `aw`, 0x00RRGGBB), in
/// `clip`: copied, or blended (premultiplied, as Wayland's ARGB).
fn draw_layer(px: &mut [u32], aw: i32, clip: Rect, l: &jinxed::wl::server::Layer, blend: bool) {
    let v = l.view;
    let x0 = l.x.max(clip.x);
    let x1 = (l.x + v.w).min(clip.right());
    let y0 = l.y.max(clip.y);
    let y1 = (l.y + v.h).min(clip.bottom());
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let mut buf = [0u32; 256];
    for y in y0..y1 {
        let row = v.offset + (y - l.y) as u64 * v.stride as u64;
        if !blend {
            let line = &mut px[(y * aw + x0) as usize..(y * aw + x1) as usize];
            // SAFETY: `line`'s own pixels, as bytes.
            let bytes = unsafe { core::slice::from_raw_parts_mut(line.as_mut_ptr() as *mut u8, line.len() * 4) };
            crate::lx::memfd::copy(v.mem.id, v.mem.gen, row + (x0 - l.x) as u64 * 4, bytes, false);
            line.iter_mut().for_each(|d| *d &= 0x00FF_FFFF);
            continue;
        }
        let mut x = x0;
        while x < x1 {
            let n = ((x1 - x) as usize).min(buf.len());
            let at = row + (x - l.x) as u64 * 4;
            // SAFETY: `buf`'s own pixels, as bytes.
            let bytes = unsafe { core::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, n * 4) };
            let got = crate::lx::memfd::copy(v.mem.id, v.mem.gen, at, bytes, false) / 4;
            let line = &mut px[(y * aw + x) as usize..(y * aw + x) as usize + n];
            for (d, &s) in line[..got].iter_mut().zip(buf[..got].iter()) {
                *d = over(s, *d);
            }
            x += n as i32;
        }
    }
}

/// Titles a program may not use: they would pass for jyu.
fn reserved_title(title: &str) -> bool {
    title.trim_start().get(..3).is_some_and(|t| t.eq_ignore_ascii_case("jyu"))
}

/// Syscall `window(w, h, title)` from task `task`. False with no graphics
/// screen, a second window, a size out of range, a title starting with
/// "jyu", or no room. A window larger than the screen holds is made
/// smaller (`window_size` tells). `comes_in_front` says if it takes
/// the keys.
pub fn open_window(task: u32, w: i64, h: i64, title: &str) -> bool {
    let Some(ui) = ui() else { return false };
    if app_of_task(ui, task).is_some() || reserved_title(title) {
        return false;
    }
    let Some((w, h)) = ui.desktop.app_size(w, h) else { return false };
    let Some(slot) = room(ui) else { return false };
    let pages = (w * h * 4) as u64;
    let pages = pages.div_ceil(PAGE);
    let Some(pixels) = process::frames().alloc_contiguous(pages) else { return false };
    let kind = match sched::program_of(task) {
        Some("paint") => Kind::Paint,
        Some("tabi") => Kind::Browser,
        Some("files") => Kind::Files,
        Some("edit") => Kind::Edit,
        Some("store") => Kind::Store,
        Some("music") => Kind::Music,
        Some("monitor") => Kind::Monitor,
        Some("calc") => Kind::Calc,
        Some("camera") => Kind::Camera,
        Some("view") => Kind::View,
        Some("choose") => Kind::Choose,
        Some("find") => Kind::Find,
        _ => listed_kind(task),
    };
    let added = if comes_in_front(ui, task) {
        ui.desktop.add(Owner::Task(task), kind, title, w, h)
    } else {
        ui.desktop.add_behind(Owner::Task(task), kind, title, w, h)
    };
    let Some(win) = added else {
        let frames = process::frames();
        for k in 0..pages {
            frames.free(pixels + k * PAGE);
        }
        return false;
    };
    if ui.desktop.focused() != Some(win) && is_question(task) {
        notes::waits(win, title);
    }
    let typed = if kind == Kind::Find { core::mem::take(&mut ui.for_search).0 } else { event::Queue::default() };
    let app = App { task, wl: false, win: Some(win), w, h, pixels, pages, events: typed };
    app.pixels().fill(0);
    ui.apps[slot] = Some(app);
    sched::wake_jsh();
    true
}

/// Syscall `draw(pixels)`: the window's new content, w * h pixels of 4
/// bytes (blue, green, red, and how much of the glass shows if the window
/// is clear), row after row.
pub fn draw_window(task: u32, data: &[u8]) -> bool {
    let Some(ui) = ui() else { return false };
    let Some(app) = app_of_task(ui, task) else { return false };
    let Some(win) = app.win else { return false };
    let clear = ui.desktop.get(win).is_some_and(|w| w.clear);
    let Some(app) = app_of_task(ui, task) else { return false };
    let px = app.pixels();
    if data.len() < px.len() * 4 {
        return false;
    }
    let r = jinxed::gfx::update(px, app.w as usize, data, clear);
    if !r.is_empty() {
        ui.desktop.content_changed(win, r);
        sched::wake_jsh();
    }
    true
}

/// Syscall `resize(w, h)`: the size `task` was asked to draw its window
/// at; or 0, 0: it wants to be asked (the maximize button shows); or 0, 1:
/// its window is clear, glass where its pixels say so.
pub fn resize_window(task: u32, w: u64, h: u64) -> bool {
    let Some(ui) = ui() else { return false };
    let Some(win) = app_of_task(ui, task).and_then(|a| a.win) else { return false };
    if (w, h) == (0, 0) {
        ui.desktop.set_sizable(win);
        return true;
    }
    if (w, h) == (0, 1) {
        ui.desktop.set_clear(win);
        return true;
    }
    // The size it has: only to draw again (`event::WORDS`).
    if app_of_task(ui, task).is_some_and(|a| (a.w as u64, a.h as u64) == (w, h)) {
        return true;
    }
    let Some((w, h)) = ui.desktop.asked(win).filter(|&(aw, ah)| (aw as u64, ah as u64) == (w, h)) else { return false };
    let Some((pixels, pages)) = pixels_for(w, h) else { return false };
    ui.desktop.resize(win, w, h);
    let Some(app) = app_of_task(ui, task) else { return false };
    let (old, old_w) = (app.pixels(), app.w as usize);
    let was = (app.pixels, app.pages);
    (app.pixels, app.pages, app.w, app.h) = (pixels, pages, w, h);
    // What it showed stays until it draws again.
    let n = old_w.min(w as usize);
    for (new, old) in app.pixels().chunks_exact_mut(w as usize).zip(old.chunks_exact(old_w)) {
        new[..n].copy_from_slice(&old[..n]);
    }
    for k in 0..was.1 {
        process::frames().free(was.0 + k * PAGE);
    }
    true
}

/// Syscall `window_size()`: `w << 16 | h` of `task`'s window's content;
/// 0 if it has none (or it was closed).
pub fn window_size(task: u32) -> u64 {
    match ui().and_then(|ui| app_of_task(ui, task)) {
        Some(a) if a.win.is_some() => (a.w as u64) << 16 | a.h as u64,
        _ => 0,
    }
}

/// Syscall `event()`: the next event of `task`'s window; 0 if none.
pub fn next_event(task: u32) -> u64 {
    ui().and_then(|ui| app_of_task(ui, task)).map_or(0, |a| a.events.pop())
}

/// Task `task` ended: its window goes.
pub fn task_ended(task: u32) {
    notes::ended(task);
    idle::ended(task);
    let Some(ui) = ui() else { return };
    for slot in ui.apps.iter_mut() {
        if matches!(slot, Some(a) if a.task == task && !a.wl) {
            let app = slot.take().unwrap();
            if let Some(win) = app.win {
                ui.desktop.remove(win);
                notes::window_seen(win);
            }
            app.free();
            sched::wake_jsh();
        }
    }
}

/// The screen is locked, or nobody logged in yet.
pub fn locked() -> bool {
    ui().is_some_and(|ui| matches!(ui.gate, Some(Gate::Login(..))))
}

/// Is there a taskbar, that says what goes on, and notifications?
pub fn has_bar() -> bool {
    fb::active() && ui().is_some_and(|ui| !ui.text)
}

/// A password is being typed.
pub fn secret() -> bool {
    ui().is_some_and(|ui| match &ui.gate {
        Some(Gate::Login(..)) => true,
        Some(Gate::Installer(i, _)) => i.step() == installer::Step::Account,
        None => prefs::has_keys(ui),
    })
}

/// The keys that no program gets, whichever window has the focus: the
/// volume's, the brightness' and those of players (even when the screen is locked), all of
/// them while the screen is locked, a password typed in the settings,
/// Print Screen, Alt+Tab, Alt+F4, Super alone, Super+L, those of the desktops, Super+A and the
/// control centre's, and the pages of jyu's past. True if `k` was one.
pub fn shortcut(k: Key) -> bool {
    idle::touched();
    let mut ui = ui();
    if matches!(k, Key::Brighter | Key::Darker) {
        crate::backlight::key(k == Key::Brighter, false);
        return true;
    }
    if matches!(k, Key::VolumeUp | Key::VolumeDown | Key::Mute) {
        if let Some(ui) = ui {
            prefs::volume_key(ui, k);
        }
        return true;
    }
    if let Some(ui) = &mut ui {
        // Those of players too, for the one that played last. With none open
        // they go on to the window with the keys: a Linux player's.
        if let Some(e) = event::media(k) {
            if let Some(a) = app_of_task(ui, sound::player()) {
                a.events.push(e);
                return true;
            }
        }
        if let Some(b) = &mut ui.power {
            let answer = b.key(k);
            ui.desktop.damage(powerbox::area());
            power_answer(ui, answer);
            return true;
        }
        if ui.gate.is_some() {
            gate_key(ui, k);
            return true;
        }
    }
    match (k, &mut ui) {
        (Key::Escape, Some(ui)) if ui.desktop.carries() => carry::end(ui),
        (Key::Escape, Some(ui)) if !ui.text && !overview::is_open() && (ui.desktop.menu_open || ui.desktop.popup.is_some()) => ui.desktop.dismiss(),
        (Key::PrintScreen, Some(_)) => drop(shot::take()),
        (Key::AltTab(n), Some(ui)) if !ui.text && !overview::is_open() => {
            ui.desktop.next_window(n as usize);
            // Now, not at the next `poll`: keys already waiting are for it.
            compositor::focus(ui.desktop.focused());
        }
        (Key::Lock, Some(ui)) => lock(ui),
        (Key::Desk(Desk::Overview), Some(ui)) => overview::open(ui),
        (_, Some(ui)) if overview::is_open() => overview::key(ui, k),
        (Key::Control, Some(ui)) if !ui.text => control::toggle(ui, true),
        (Key::Desk(what), Some(ui)) if !ui.text => {
            match what {
                Desk::Show(n) => ui.desktop.show_desk(n),
                Desk::Send(n) => ui.desktop.send_to_desk(n),
                Desk::Snap(dx, dy) => {
                    let action = ui.desktop.snap(dx, dy);
                    act(ui, action);
                }
                Desk::Find => find(ui, None),
                Desk::Close => {
                    if let Some(id) = ui.desktop.focused() {
                        act(ui, Action::Close(id));
                    }
                }
                Desk::Overview => {}
            }
            compositor::focus(ui.desktop.focused());
        }
        (Key::Menu, Some(ui)) if !ui.text => {
            control::close(ui);
            ui.desktop.toggle_menu();
        }
        (Key::PrintScreen | Key::AltTab(_) | Key::Lock | Key::Control | Key::Menu | Key::Desk(_), _) => {}
        // A letter in the menu: what is looked for.
        (Key::Char(c), Some(ui)) if !ui.text && ui.desktop.menu_open => {
            find(ui, Some(c));
        }
        (_, Some(ui)) if !ui.text && ui.desktop.menu_open => {
            let action = ui.desktop.menu_key(k);
            act(ui, action);
        }
        (_, Some(ui)) if !ui.text && sched::now_ms() < ui.for_search.1 => {
            ui.for_search.0.push(event::key(k, jinxed::keyboard::shift(), jinxed::keyboard::ctrl()));
        }
        (_, Some(ui)) if control::is_open() => control::key(ui, k),
        (_, Some(ui)) if !ui.text => {
            return prefs::key(ui, k) || (ui.jyu.is_some() && ui.jyu == ui.desktop.focused() && page_key(k));
        }
        _ => return page_key(k),
    }
    true
}

/// Page Up and Page Down in jyu; any other key goes back to the end. With
/// Shift only, while a program reads the keys as they come.
fn page_key(k: Key) -> bool {
    match k {
        Key::PageUp | Key::PageDown if !jinxed::keyboard::shift() && crate::lx::tty::takes_keys() => return false,
        Key::PageUp => crate::console::look_back(grid().0 as isize - 1),
        Key::PageDown => crate::console::look_back(1 - grid().0 as isize),
        // What is chosen is copied as it shows.
        Key::Copy => return false,
        _ => {
            crate::console::screen();
            return false;
        }
    }
    true
}

/// The login screen, over everything, until the password is given again.
/// Programs go on behind it.
fn lock(ui: &mut Ui) {
    // Read again: the password may have changed since the start.
    let Some(account) = crate::last_account() else {
        crate::console::program_write("lock: no account, so no password to lock the screen with\n");
        return;
    };
    let mut login = Login::new(Some(account.name()));
    if core::mem::replace(&mut ui.text, false) {
        login.toggle_session();
    }
    carry::end(ui);
    overview::close(ui);
    ui.gate = Some(Gate::Login(login, Some(account)));
    // Not known yet after a start in text mode.
    ui.desktop.can_lock = true;
    // A button held now is not a click on the login.
    ui.button = true;
    ui.prefs.s.password.done("");
    compositor::focus(None);
    prefs::backdrop(ui);
    ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
    crate::serial::write_str("login: locked\n");
}

/// An install is going on: half of one helps no one.
pub fn installing() -> bool {
    ui().is_some() && !matches!(run(), Run::None)
}

/// Before the machine sleeps: whoever wakes it gives the password, if there
/// is one. In text mode jyu asks for it.
pub fn lock_now() {
    if crate::last_account().is_none() {
        return;
    }
    match ui() {
        Some(ui) if ui.gate.is_none() => {
            // The box over the rest is answered: by a sleep. Nobody said
            // that a new size can be seen.
            size::back(ui);
            ui.power = None;
            lock(ui);
        }
        Some(_) => {}
        None => crate::term::lock_soon(),
    }
}

/// The machine woke: the mouse is set up again, and all is drawn again.
pub fn woken() {
    while irq::next_mouse_byte().is_some() || irq::next_packet().is_some() {}
    fb::blank(false);
    idle::touched();
    let Some(ui) = ui() else { return };
    if ui.has_mouse || !matches!(ui.mouse, ps2mouse::Pointer::None) {
        ui.mouse = ps2mouse::init();
        crate::arch::intr::unmask(crate::arch::pic::MOUSE_IRQ);
    }
    ui.button = false;
    ui.next_clock = 0;
    ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
}

/// Tells the user, on the desktop or in jyu.
pub fn warn(text: &'static str) {
    if desktop() {
        notes::own("arcane", text, "");
    } else {
        crate::console::program_write(lang::tr(text));
        crate::console::program_write("\n");
    }
}

/// The disk of arcane's files did not come back from a sleep.
pub fn disk_gone() {
    warn(key!("the disk of arcane's files is gone or was changed: nothing more is saved, restart arcane"));
}

/// What the box over the rest was told.
fn power_answer(ui: &mut Ui, answer: Answer) {
    match answer {
        Answer::Wait => return,
        Answer::Close => {}
        Answer::Keep => size::keep(ui),
        Answer::Back => size::back(ui),
        Answer::Restart => restart(),
        Answer::ShutDown => {
            shut_down();
            crate::console::program_write("shut down: not supported on this machine\n");
        }
    }
    // Closed, or still on.
    ui.desktop.damage(powerbox::area());
    ui.power = None;
    compositor::focus(if ui.gate.is_some() { None } else { ui.desktop.focused() });
}

fn power_open(ui: &mut Ui, b: PowerBox) {
    // Another box asks now: nobody said the new size can be seen.
    size::back(ui);
    // What the mouse holds is let go: its release will be the box's.
    let (x, y) = ui.desktop.pointer;
    if ui.gate.is_none() {
        let action = ui.desktop.pointer(x, y, false, false, sched::now_ms());
        act(ui, action);
    }
    ui.power = Some(b);
    compositor::focus(None);
    ui.desktop.damage(powerbox::area());
}

/// The computer's own power button: the choice, or off at once if there is
/// no desktop to show it on, or if it is there already.
pub fn power_button() {
    match ui() {
        // Half an install helps no one.
        Some(_) if installing() => crate::serial::write_str("power: not while installing\n"),
        _ if crate::suspend::settings().button && crate::power::can_suspend() => crate::suspend::ask(),
        Some(ui) if !ui.text && !ui.power.is_some_and(|b| b.asks()) => power_open(ui, PowerBox::button(sched::now_ms())),
        _ => shut_down(),
    }
}

pub fn battery_low(percent: u8) {
    match ui() {
        Some(ui) if !ui.text => {
            if ui.power.is_none() {
                power_open(ui, PowerBox::low(percent));
            }
        }
        _ => {
            use core::fmt::Write;
            let mut line = jinxed::settings::draw::Buf::<64>::new();
            let _ = writeln!(line, "\nbattery: {percent}% left, nearly empty");
            crate::console::program_write(line.as_str());
        }
    }
}

/// The lid was closed: the machine sleeps, or whoever opens it gives the
/// password, if there is one.
pub fn lid_closed() {
    if crate::suspend::settings().lid && crate::suspend::wise() {
        crate::suspend::ask();
        return;
    }
    if let Some(ui) = ui() {
        if ui.gate.is_none() && !ui.text && ui.desktop.can_lock {
            lock(ui);
        }
    }
}

/// Something about Bluetooth changed, or where the sound goes.
pub fn bluetooth_changed() {
    if let Some(ui) = ui() {
        prefs::bluetooth_changed(ui);
    }
}

/// The battery, the mains or the temperature changed; `bar`: also what the
/// taskbar shows.
pub fn power_changed(bar: bool) {
    let Some(ui) = ui() else { return };
    prefs::power_changed(ui);
    if bar {
        // The battery is on the one along the top, on glass.
        let l = ui.desktop.layout();
        for r in [l.bar, l.top] {
            ui.desktop.damage_above(r);
        }
    }
}

/// The panel is brighter or darker, or can be made so now.
pub fn backlight_changed() {
    if let Some(ui) = ui() {
        prefs::backlight_changed(ui);
        control::changed(ui);
    }
}

/// Task `id`'s window has the keys: only then may the program use the
/// clipboard or start another one for the user.
pub fn has_keys(id: u32) -> bool {
    ui().is_some_and(|ui| {
        let focused = if ui.gate.is_some() || ui.text { None } else { ui.desktop.focused() };
        focused.is_some() && app_of_task(ui, id).is_some_and(|a| a.win == focused)
    })
}

/// A key typed on the desktop: false if it is jsh's (jyu has the focus, or
/// there is no desktop), true if it went to the focused program, or
/// nowhere: jsh, unseen, must not run what is typed at another window.
/// Ctrl+C goes to an arcane program (it copies there); from any other window it
/// stops the program jsh waits for.
pub fn key(k: Key) -> bool {
    let Some(ui) = ui() else { return false };
    if ui.gate.is_some() {
        gate_key(ui, k);
        return true;
    }
    if ui.text {
        return false;
    }
    ui.late_front.busy();
    look_front(ui);
    let focused = ui.desktop.focused();
    if focused.is_some() && focused == ui.jyu {
        if k != Key::Copy {
            return false;
        }
        if let Some(s) = ui.chosen {
            // SAFETY: only used here.
            clip().set(s.text(cells(), grid(), unsafe { &mut *addr_of_mut!(CHOSEN) }));
        }
        return true;
    }
    let soon = ui.front.too_soon(sched::now_ms());
    match focused.filter(|id| !is_wl(ui, *id)).and_then(|id| app_of_window(ui, id)) {
        Some(_) if k == Key::Enter && soon => {}
        Some(app) => app.events.push(event::key(k, jinxed::keyboard::shift(), jinxed::keyboard::ctrl())),
        None if k == Key::CtrlC => return false,
        None => {}
    }
    true
}

/// A key for the gate. A right password opens the desktop.
fn gate_key(ui: &mut Ui, k: Key) {
    match &mut ui.gate {
        Some(Gate::Login(l, account)) => {
            if l.key(k, sched::now_ms()) {
                let right = account.as_ref().is_some_and(|a| account::check(a, l.password()));
                l.clear();
                if right {
                    crate::serial::write_str("login: ok\n");
                    let text = l.text_session();
                    open_desktop(ui);
                    if text {
                        crate::serial::write_str("login: text session\n");
                        ui.text = true;
                    }
                    return;
                }
                crate::serial::write_str("login: wrong password\n");
                l.wrong(sched::now_ms());
            }
            ui.desktop.damage(login::area());
        }
        Some(Gate::Installer(i, _)) => {
            let a = i.key(k);
            installer_action(ui, a);
        }
        None => {}
    }
}

fn gate_click(ui: &mut Ui, x: i32, y: i32) {
    match &mut ui.gate {
        Some(Gate::Login(l, _)) => {
            let click = l.click(x, y);
            if click == Some(Click::Session) {
                l.toggle_session();
            }
            match click {
                Some(Click::LogIn) => gate_key(ui, Key::Enter),
                Some(Click::Session) => ui.desktop.damage(login::area()),
                Some(Click::Restart) => restart(),
                Some(Click::ShutDown) => {
                    shut_down();
                    l.say(key!("this machine cannot turn itself off"));
                    ui.desktop.damage(login::area());
                }
                None => {}
            }
        }
        Some(Gate::Installer(i, _)) => {
            i.set_glass(ui.assets.glass().is_some());
            let a = i.click(x, y);
            installer_action(ui, a);
        }
        None => {}
    }
}

fn installer_action(ui: &mut Ui, a: installer::Action) {
    match a {
        installer::Action::None => {}
        installer::Action::Close => {
            crate::serial::write_str("installer: closed\n");
            open_desktop(ui);
            return;
        }
        installer::Action::Start => {
            crate::serial::write_str("installer: starting\n");
            *run() = Run::Starting;
        }
        installer::Action::Restart => {
            crate::serial::write_str("installer: restart\n");
            restart();
        }
        installer::Action::Region => {
            if let Some(Gate::Installer(i, _)) = &ui.gate {
                let r = i.region();
                // An install writes the file again, and stops if it cannot.
                let _ = apply_region(ui, &r);
                use core::fmt::Write as _;
                let mut log = crate::serial::Serial;
                let _ = writeln!(log, "region: {} {}", jinxed::keymap::name(r.keyboard), r.zone_name());
            }
        }
    }
    ui.desktop.damage(installer::area());
}

/// Keeps `r` in its file and applies it; another language is seen at once,
/// everywhere. False if the disk said no: it lasts until the power goes.
fn apply_region(ui: &mut Ui, r: &jinxed::region::Region) -> bool {
    let mut out = [0u8; jinxed::region::FILE_MAX];
    let n = r.write(&mut out);
    // First the file: the programs told of a new language read it.
    let kept = disk::files().write(jinxed::region::PATH, &out[..n]).is_ok();
    let before = lang::current();
    jinxed::region::apply(r);
    if lang::current() == before {
        return kept;
    }
    // Their names may be the menu's own in this one.
    jinxed::launchers::changed();
    ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
    for app in ui.apps.iter_mut().flatten().filter(|a| !a.wl) {
        app.events.push_sure(event::WORDS << 32);
    }
    kept
}

fn refused(r: Refused) -> &'static str {
    match r {
        Refused::TooSmall => key!("the disk is too small"),
        Refused::NoBootFiles => key!("the boot files are missing"),
        Refused::BootFilesTooBig => key!("the boot files are too big"),
        Refused::SmallBoot => key!("its boot partition is too small for this arcane"),
        Refused::NoArcane => key!("the arcane on the disk is damaged"),
        Refused::Jiro => key!("it was installed by jiro: arcane cannot update it"),
        Refused::OldJfs => key!("this arcane's file system is too old to update"),
        Refused::NoRoom => key!("the disk is too full: free some room in arcane first"),
    }
}

/// Moves the install on, once step 3 is drawn.
fn install_step(ui: &mut Ui) {
    let Some(Gate::Installer(i, blk)) = &mut ui.gate else { return };
    // SAFETY: only poll, in jsh's task, uses RUN.
    let run = run();
    match run {
        Run::None => return,
        Run::Starting => {
            if !ui.pending.is_empty() {
                return;
            }
            *run = Run::None;
            let updates = i.updates();
            // Language, keyboard and time zone: in the files copied over.
            let mut out = [0u8; jinxed::region::FILE_MAX];
            let n = i.region().write(&mut out);
            // Without it the installed arcane would start in US QWERTY, and a
            // password typed in another layout would no longer match.
            if !updates && disk::files().write(jinxed::region::PATH, &out[..n]).is_err() {
                i.clear_passwords();
                log_failure("the keyboard layout was not saved");
                i.fail(key!("the keyboard layout was not saved"));
                return;
            }
            let made = if updates {
                crate::serial::write_str("installer: update\n");
                Ok(None)
            } else {
                crate::serial::write_str("installer: region saved\n");
                let mut salt = [0u8; 16];
                crate::rng::bytes(&mut salt);
                account::make(i.name(), i.password(), salt).map(Some)
            };
            i.clear_passwords();
            // The disk chosen: the installer lists them in the order found.
            let chosen = blk.iter().flatten().nth(i.chosen()).copied();
            // An arcane to update stays where it is.
            let start = chosen.filter(|_| updates).and_then(disk::arcane_start).unwrap_or(jinxed::mbr::jfs_start(chosen.map_or(0, |b| b.shift())) as u64);
            let sectors = chosen.map_or(0, |b| jinxed::gpt::jfs_end(b.sectors(), b.shift())).saturating_sub(start);
            let started = match (made, chosen) {
                // The table's memory is taken only for an install that goes.
                (Ok(account), Some(blk)) => match disk::target_table(sectors) {
                    Some(table) => {
                        // What a stick or card held is no longer there to read.
                        crate::media::forget(&blk);
                        blk.keep();
                        let target = Drive::Part { blk, start, sectors };
                        match account {
                            Some(account) => install::Job::new(Drive::Whole(blk), target, table, account, disk::files()),
                            None => install::Job::update(Drive::Whole(blk), target, table, disk::files()),
                        }
                        .map_err(refused)
                    }
                    None => Err(key!("no memory for the new disk")),
                },
                (Err(_), _) => Err(key!("the account is not valid")),
                (Ok(_), None) => Err(key!("no disk")),
            };
            match started {
                Ok(job) => *run = Run::Going(job, sched::now_ms()),
                Err(why) => {
                    log_failure(why);
                    i.fail(why);
                }
            }
        }
        Run::Going(job, started) => {
            let src = disk::files();
            let mut state = State::Working;
            for _ in 0..STEPS_PER_POLL {
                state = job.step(src);
                if state != State::Working {
                    break;
                }
            }
            let (done, total) = job.progress();
            let left = install::minutes_left(sched::now_ms().saturating_sub(*started), done, total);
            let before = i.at();
            i.working(done, total, job.phase(), job.files(), left);
            match state {
                State::Working => {}
                State::Done => {
                    crate::serial::write_str("installer: done\n");
                    i.finished();
                    *run = Run::None;
                }
                State::Failed(why) => {
                    log_failure(why);
                    i.fail(why);
                    *run = Run::None;
                }
            }
            // Glass takes long to draw: not for each block written.
            if i.at() == before {
                return;
            }
        }
    }
    ui.desktop.damage(installer::area());
}

fn log_failure(why: &str) {
    crate::serial::write_str("installer: failed: ");
    crate::serial::write_str(why);
    crate::serial::write_str("\n");
}

/// The gate goes and the whole desktop is drawn.
fn open_desktop(ui: &mut Ui) {
    ui.gate = None;
    ui.button = false;
    prefs::backdrop(ui);
    ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
}
