//! The desktop on the graphics screen. jyu's 80x25 cells live in RAM and
//! are drawn in the jyu window; the mouse moves the pointer; the taskbar
//! shows the clock and the volume.
//!
//! Programs can have one window each (`window`, `draw`, `event`): kiro
//! keeps a copy of its pixels and a queue of its events. Linux programs
//! get theirs from the Wayland compositor (`wl_*`), as many as they open.
//!
//! Runs in jsh's task (`poll`, from both of jsh's waiting loops) and in
//! programs' syscalls; kiro code is never interrupted by another task, so
//! the statics below are never used by two at once, and nothing here draws
//! on the screen except `poll`. Without a framebuffer everything here does
//! nothing and jyu stays in VGA text.

use core::ptr::addr_of_mut;

use kiro::desktop::draw::{self, Assets, Status, POINTER_H, POINTER_W};
use kiro::desktop::{self, event, Action, Desktop, Item, Kind, Owner, Window};
use kiro::gfx::{Canvas, Color, Rect, CELL_H, CELL_W};
use kiro::account::{self, Account};
use kiro::keyboard::Key;
use kiro::install::{self, Refused, State};
use kiro::installer::{self, Installer};
use kiro::login::{self, Login, Power};
use kiro::memory::frames::FrameAllocator;
use kiro::memory::PAGE;
use kiro::mouse::Decoder;
use kiro::screen::{Screen, HEIGHT, WIDTH};

use crate::arch::{irq, outb, outw, ps2mouse};
use crate::arch::ata::Ata;
use crate::disk::{self, Drive};
use crate::compositor::{self, Pointer};
use crate::{fb, process, rtc, sched, sound};

mod prefs;
pub use prefs::{set_hardware, Hardware};

/// Redraws at most this often (pointer moves are drawn at once).
const FRAME_MS: u64 = 33;
const CLOCK_MS: u64 = 1000;
/// jyu's window content: the cells, with a margin and a status line.
const PAD_X: i32 = 12;
const PAD_Y: i32 = 10;
const STATUS_H: i32 = 21;
const JYU_W: i32 = WIDTH as i32 * CELL_W + 2 * PAD_X;
const JYU_H: i32 = HEIGHT as i32 * CELL_H + 2 * PAD_Y + STATUS_H;
const PROMPT: &[u8] = b"jsh> ";
/// Program windows: at most this many (their sizes: `Desktop::app_size`).
const MAX_APPS: usize = desktop::MAX_WINDOWS;
/// A window opened later than this after jsh started its program goes
/// behind the focused one: a background program cannot take the keys.
const FOCUS_MS: u64 = 3000;
/// Events waiting for a program (their encoding: `kiro::desktop::event`).
const EVENTS: usize = 32;
/// The browser, run from the menu.
const TABI: &str = "/jiro/system/programs/tabi.jx";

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
    events: [u64; EVENTS],
    head: usize,
    len: usize,
}

impl App {
    fn pixels(&self) -> &'static mut [Color] {
        // SAFETY: frames taken for this app until `free`.
        unsafe { core::slice::from_raw_parts_mut(self.pixels as *mut Color, (self.w * self.h) as usize) }
    }

    fn push(&mut self, e: u64) {
        if self.len < EVENTS {
            self.events[(self.head + self.len) % EVENTS] = e;
            self.len += 1;
        }
    }

    /// A pointer move: it takes the place of a move still waiting at the
    /// end of the queue, so moves never fill it.
    fn push_move(&mut self, e: u64) {
        if self.len > 0 {
            let last = (self.head + self.len - 1) % EVENTS;
            if event::kind(self.events[last]) == event::MOVE {
                self.events[last] = e;
                return;
            }
        }
        self.push(e);
    }

    fn pop(&mut self) -> u64 {
        if self.len == 0 {
            return 0;
        }
        let e = self.events[self.head];
        self.head = (self.head + 1) % EVENTS;
        self.len -= 1;
        e
    }

    fn free(&self) {
        let frames = process::frames();
        for k in 0..self.pages {
            frames.free(self.pixels + k * PAGE);
        }
    }
}

/// A cell colour of jyu: the VGA colours, a little softer
/// (`kiro::screen::PALETTE`), with jiro's red in the chosen accent.
fn colour(i: u8) -> Color {
    let i = i & 0xF;
    if i == kiro::screen::ACCENT_INDEX {
        draw::accent()
    } else {
        kiro::screen::PALETTE[i as usize]
    }
}

/// A screen in front of the desktop, that takes every key and click until
/// it lets the user in.
pub enum Gate {
    /// The account (`None`: its file is damaged and no one gets in).
    Login(Login, Option<Account>),
    /// jiro started from its USB stick: install it on `Ata`, or close
    /// the installer and use it as it is.
    Installer(Installer, Option<Ata>),
}

/// The install, once the account step is done.
enum Run {
    None,
    /// Next poll, once step 3 is on the screen: make the account (slow on
    /// purpose) and start.
    Starting,
    Going(install::Job<'static, Drive, Drive>, u64),
}

/// In .bss, not in kiro's image: set to `Run::None` by `init`.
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
    mouse: Decoder,
    has_mouse: bool,
    jyu: Option<u32>,
    pointer_drawn: Rect,
    last_frame: u64,
    pending: Rect,
    next_clock: u64,
    time: [u8; 5],
    date: [u8; 10],
    volume: u8,
    apps: [Option<App>; MAX_APPS],
    /// Keys for jsh, from the menu and the icons ("cd /jiro/home\nls\n").
    typed: [u8; 64],
    typed_len: usize,
    typed_at: usize,
    /// The settings window and what it changes.
    prefs: prefs::Prefs,
    /// kumi's text mode: jyu's cells fill the screen, no desktop.
    text: bool,
}

/// In .bss: `init` fills it and sets UI_SET.
static mut UI: core::mem::MaybeUninit<Ui> = core::mem::MaybeUninit::uninit();
static UI_SET: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// jyu's screen cells, and what the window shows of them.
static mut CELLS: [u16; WIDTH * HEIGHT] = [0x0F20; WIDTH * HEIGHT];
static mut SHOWN: [u16; WIDTH * HEIGHT] = [0; WIDTH * HEIGHT];
static mut CURSOR: (usize, usize) = (0, 0);
static mut CURSOR_SHOWN: (usize, usize) = (usize::MAX, 0);

fn ui() -> Option<&'static mut Ui> {
    if !UI_SET.load(core::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    // SAFETY: written once by `init` before UI_SET.
    unsafe { Some((*addr_of_mut!(UI)).assume_init_mut()) }
}

/// Switches to graphics if there is a framebuffer (`given` by jiro-boot,
/// or the adapter); `text` is the boot log so far, when it is in the VGA
/// text buffer (`None`: it is already in `screen`'s cells). Returns
/// (graphics on, mouse found). With graphics on, the boot log goes on in
/// `screen`: the VGA text buffer is gone. `text_only`: jyu's cells on the
/// whole screen, and no desktop (kumi's text mode).
pub fn init(
    frames: &mut FrameAllocator,
    ram: &[kiro::memory::MemRegion],
    given: Option<kiro::bootinfo::Framebuffer>,
    text: Option<&Screen>,
    gate: Option<Gate>,
    text_only: bool,
) -> (bool, bool) {
    if let Some(text) = text {
        // SAFETY: nothing else uses CELLS yet.
        text.copy_to(unsafe { &mut *addr_of_mut!(CELLS) });
    }
    if !fb::init(frames, ram, given) {
        return (false, false);
    }
    let has_mouse = !text_only && ps2mouse::init();
    if has_mouse {
        crate::arch::pic::unmask(crate::arch::pic::MOUSE_IRQ);
    }
    let mut desktop = Desktop::new();
    // The taskbar as it was left.
    let mut saved = [0u8; kiro::taskbar::FILE_MAX];
    if let Ok(n) = disk::files().read(kiro::taskbar::PATH, 0, &mut saved) {
        desktop.set_bar(kiro::taskbar::Config::parse(&saved[..n]));
    }
    let jyu = if text_only { None } else { desktop.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", JYU_W, JYU_H) };
    let now = rtc::now();
    let ui = Ui {
        gate,
        button: false,
        desktop,
        assets: Assets::load(),
        mouse: Decoder::with_wheel(ps2mouse::four_bytes()),
        has_mouse,
        jyu,
        pointer_drawn: Rect::EMPTY,
        last_frame: 0,
        pending: Rect::new(0, 0, desktop::w(), desktop::h()),
        next_clock: 0,
        time: now.time(),
        date: now.date(),
        volume: sound::volume(),
        apps: [const { None }; MAX_APPS],
        typed: [0; 64],
        typed_len: 0,
        typed_at: 0,
        prefs: prefs::Prefs::new(),
        text: text_only,
    };
    unsafe {
        (*addr_of_mut!(RUN)).write(Run::None);
        (*addr_of_mut!(UI)).write(ui);
    }
    UI_SET.store(true, core::sync::atomic::Ordering::Relaxed);
    if let Some(ui) = self::ui() {
        prefs::init(ui);
    }
    (true, has_mouse)
}

/// A USB mouse was found: show the pointer even with no PS/2 mouse.
pub fn mouse_plugged() {
    if let Some(ui) = ui() {
        ui.has_mouse = true;
    }
}

pub fn active() -> bool {
    ui().is_some() && fb::active()
}

/// jyu's screen in graphics mode: the RAM cells, with the next character
/// at `row, col`. Call once.
pub fn screen((row, col): (usize, usize)) -> Screen<'static> {
    // SAFETY: called once; the console uses CELLS from now on (and `poll`
    // reads it, never at the same time).
    let mut s = Screen::new(unsafe { &mut *addr_of_mut!(CELLS) });
    s.set_position(row, col);
    s
}

/// The cursor moved (graphics mode).
pub fn cursor_at(row: usize, col: usize) {
    unsafe { *addr_of_mut!(CURSOR) = (row, col) };
}

/// A key typed for jsh by the desktop, if any.
pub fn take_typed() -> Option<u8> {
    let ui = ui()?;
    if ui.typed_at == ui.typed_len {
        return None;
    }
    let b = ui.typed[ui.typed_at];
    ui.typed_at += 1;
    Some(b)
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

/// When `poll` wants to run again, merged with `other`.
pub fn next_due(other: Option<u64>) -> Option<u64> {
    let Some(ui) = ui().filter(|ui| !ui.text) else {
        return other;
    };
    let mut due = ui.next_clock;
    if !matches!(run(), Run::None) {
        due = 0;
    }
    if !ui.pending.is_empty() {
        due = due.min(ui.last_frame + FRAME_MS);
    }
    if let Some(t) = compositor::next_due() {
        due = due.min(t);
    }
    Some(other.map_or(due, |o| o.min(due)))
}

/// Mouse, clock, jyu's cells, and drawing what changed.
pub fn poll() {
    let Some(ui) = ui() else {
        while irq::next_mouse_byte().is_some() {}
        return;
    };
    if ui.text {
        while irq::next_mouse_byte().is_some() {}
        return text_poll(ui);
    }
    let now = sched::now_ms();
    let mut moved = false;
    while let Some(b) = irq::next_mouse_byte() {
        let Some(p) = ui.mouse.feed(b) else { continue };
        let (x, y) = ui.desktop.pointer;
        moved = true;
        if ui.gate.is_some() {
            let (x, y) = ((x + p.dx as i32).clamp(0, desktop::w() - 1), (y + p.dy as i32).clamp(0, desktop::h() - 1));
            ui.desktop.pointer = (x, y);
            let pressed = p.left && !ui.button;
            ui.button = p.left;
            if pressed {
                gate_click(ui, x, y);
            }
            continue;
        }
        let action = ui.desktop.pointer(x + p.dx as i32, y + p.dy as i32, p.left, p.right, now);
        act(ui, action);
        if p.dz != 0 {
            let action = ui.desktop.wheel(p.dz as i32);
            act(ui, action);
        }
    }
    if now >= ui.next_clock {
        ui.next_clock = now + CLOCK_MS;
        let utc = rtc::utc();
        let t = kiro::region::local(kiro::region::zone(), utc);
        if let Some(Gate::Installer(i, _)) = &mut ui.gate {
            i.set_time(utc);
        }
        if t.time() != ui.time || t.date() != ui.date {
            ui.time = t.time();
            ui.date = t.date();
            let r = ui.desktop.clock_rect();
            ui.desktop.damage(r);
            prefs::tick(ui);
            match ui.gate {
                Some(Gate::Login(..)) => ui.desktop.damage(login::clock()),
                Some(Gate::Installer(..)) => ui.desktop.damage(installer::area()),
                None => {}
            }
        }
    }
    if sound::volume() != ui.volume {
        ui.volume = sound::volume();
        let r = ui.desktop.volume_rect();
        ui.desktop.damage(r);
    }
    install_step(ui);
    compositor::poll(now);
    compositor::focus(if ui.gate.is_some() { None } else { ui.desktop.focused() });
    cells_changed(ui);
    let damage = ui.desktop.take_damage();
    ui.pending = ui.pending.union(damage);
    let mut copy = Rect::EMPTY;
    if !ui.pending.is_empty() && now >= ui.last_frame + FRAME_MS {
        render(ui, ui.pending);
        copy = ui.pending;
        ui.pending = Rect::EMPTY;
        ui.last_frame = now;
    }
    let (px, py) = ui.desktop.pointer;
    let pointer = Rect::new(px, py, POINTER_W, POINTER_H);
    if moved || !copy.is_empty() || ui.pointer_drawn.is_empty() {
        if pointer != ui.pointer_drawn {
            copy = copy.union(ui.pointer_drawn);
        }
        fb::present(copy);
        if ui.has_mouse {
            draw::pointer(&mut fb::front(), px, py);
            ui.pointer_drawn = pointer;
        }
    }
}

/// Text mode: draws the cells that changed (and the cursor), twice their
/// size when the screen has room, in the middle of a black screen.
fn text_poll(ui: &mut Ui) {
    let (w, h) = (desktop::w(), desktop::h());
    let big = w >= 2 * WIDTH as i32 * CELL_W && h >= 2 * HEIGHT as i32 * CELL_H;
    let k = if big { 2 } else { 1 };
    let (x0, y0) = ((w - k * WIDTH as i32 * CELL_W) / 2, (h - k * HEIGHT as i32 * CELL_H) / 2);
    let mut back = fb::back();
    let mut changed = ui.pending;
    if !changed.is_empty() {
        back.fill(changed, 0x000000);
        unsafe { (*addr_of_mut!(SHOWN)).fill(0) };
        ui.pending = Rect::EMPTY;
    }
    let (cells, shown) = unsafe { (&*addr_of_mut!(CELLS), &mut *addr_of_mut!(SHOWN)) };
    let (cursor, cursor_shown) = unsafe { (*addr_of_mut!(CURSOR), &mut *addr_of_mut!(CURSOR_SHOWN)) };
    for (i, &v) in cells.iter().enumerate() {
        let (row, col) = (i / WIDTH, i % WIDTH);
        let at_cursor = (row, col) == cursor || (row, col) == *cursor_shown;
        if v == shown[i] && !(at_cursor && cursor != *cursor_shown) {
            continue;
        }
        shown[i] = v;
        let r = Rect::new(x0 + col as i32 * CELL_W * k, y0 + row as i32 * CELL_H * k, CELL_W * k, CELL_H * k);
        back.fill(r, colour((v >> 12) as u8));
        let ch = v as u8;
        let mut buf = [0u8; 4];
        let s = if (0x20..0x7F).contains(&ch) { (ch as char).encode_utf8(&mut buf) } else { " " };
        let fg = colour((v >> 8) as u8);
        if big {
            back.text_2x(r.x, r.y, s, fg, &ui.assets.font);
        } else {
            back.text(r.x, r.y, s, fg, &ui.assets.font);
        }
        if (row, col) == cursor {
            back.fill(Rect::new(r.x, r.bottom() - 3 * k, r.w, 2 * k), 0xffffff);
        }
        changed = changed.union(r);
    }
    *cursor_shown = cursor;
    if !changed.is_empty() {
        fb::present(changed);
    }
}

/// Marks the cells that changed since they were drawn.
fn cells_changed(ui: &mut Ui) {
    let Some(id) = ui.jyu else { return };
    let (cells, shown) = unsafe { (&*addr_of_mut!(CELLS), &mut *addr_of_mut!(SHOWN)) };
    let mut changed = Rect::EMPTY;
    for row in 0..HEIGHT {
        let line = row * WIDTH;
        let Some(first) = (0..WIDTH).find(|&c| cells[line + c] != shown[line + c]) else { continue };
        let last = (first..WIDTH).rev().find(|&c| cells[line + c] != shown[line + c]).unwrap();
        changed = changed.union(cell_rect(row, first, last - first + 1));
        shown[line..line + WIDTH].copy_from_slice(&cells[line..line + WIDTH]);
    }
    let (cursor, cursor_shown) = unsafe { (*addr_of_mut!(CURSOR), &mut *addr_of_mut!(CURSOR_SHOWN)) };
    if cursor != *cursor_shown {
        if cursor_shown.0 < HEIGHT {
            changed = changed.union(cell_rect(cursor_shown.0, cursor_shown.1.min(WIDTH - 1), 1));
        }
        changed = changed.union(cell_rect(cursor.0.min(HEIGHT - 1), cursor.1.min(WIDTH - 1), 1));
        *cursor_shown = cursor;
    }
    if !changed.is_empty() {
        ui.desktop.content_changed(id, changed);
    }
}

/// Cells `col..col + n` of `row`, in content coordinates.
fn cell_rect(row: usize, col: usize, n: usize) -> Rect {
    Rect::new(PAD_X + col as i32 * CELL_W, PAD_Y + row as i32 * CELL_H, n as i32 * CELL_W, CELL_H)
}

fn render(ui: &mut Ui, r: Rect) {
    let mut back = fb::back();
    back.set_clip(r);
    let status = Status {
        time: core::str::from_utf8(&ui.time).unwrap_or("--:--"),
        date: core::str::from_utf8(&ui.date).unwrap_or(""),
        volume: ui.volume,
    };
    match &ui.gate {
        Some(Gate::Login(l, _)) => {
            login::draw(&mut back, &ui.assets, l, status.time, status.date);
            return;
        }
        Some(Gate::Installer(i, _)) => {
            installer::draw(&mut back, &ui.assets, i);
            return;
        }
        None => {}
    }
    let assets = &ui.assets;
    let focused = ui.desktop.focused();
    let apps = &ui.apps;
    let me = &*ui;
    draw::draw(&mut back, &ui.desktop, assets, &status, &mut |w, c| {
        if Some(w.id) == me.jyu {
            jyu_content(c, w, assets, focused == Some(w.id));
        } else if Some(w.id) == me.prefs.win {
            prefs::draw(me, c, w.content());
        } else if let Some(app) = apps.iter().flatten().find(|a| a.win == Some(w.id)) {
            let r = w.content();
            c.image(r.x, r.y, app.w, app.h, app.pixels());
        }
    });
}

fn jyu_content(c: &mut Canvas, w: &Window, a: &Assets, focused: bool) {
    let origin = w.content();
    let clip = c.clip();
    let cells = unsafe { &*addr_of_mut!(CELLS) };
    let local = clip.offset(-origin.x, -origin.y);
    let rows = ((local.y - PAD_Y).max(0) / CELL_H) as usize..(((local.bottom() - PAD_Y + CELL_H - 1) / CELL_H).max(0) as usize).min(HEIGHT);
    let cols = ((local.x - PAD_X).max(0) / CELL_W) as usize..(((local.right() - PAD_X + CELL_W - 1) / CELL_W).max(0) as usize).min(WIDTH);
    for row in rows {
        let line = &cells[row * WIDTH..(row + 1) * WIDTH];
        let prompt = line.iter().take(PROMPT.len()).map(|&v| v as u8).eq(PROMPT.iter().copied());
        for col in cols.clone() {
            let v = line[col];
            let (ch, attr) = (v as u8, (v >> 8) as u8);
            let x = origin.x + PAD_X + col as i32 * CELL_W;
            let y = origin.y + PAD_Y + row as i32 * CELL_H;
            let bg = colour(attr >> 4);
            let mut fg = colour(attr & 0xF);
            if prompt && col < PROMPT.len() && attr == 0x0F {
                fg = 0x8f8f8f;
            }
            c.fill(Rect::new(x, y, CELL_W, CELL_H), bg);
            let mut buf = [0u8; 4];
            let s = if (0x20..0x7F).contains(&ch) { (ch as char).encode_utf8(&mut buf) } else { " " };
            c.text(x, y, s, fg, &a.font);
        }
    }
    let (row, col) = unsafe { *addr_of_mut!(CURSOR) };
    if focused && row < HEIGHT && col < WIDTH {
        let x = origin.x + PAD_X + col as i32 * CELL_W;
        let y = origin.y + PAD_Y + row as i32 * CELL_H;
        c.fill(Rect::new(x, y + CELL_H - 3, CELL_W + 1, 2), 0xffffff);
    }
    // The status line.
    let sy = origin.y + JYU_H - STATUS_H;
    c.fill(Rect::new(origin.x, sy, origin.w, 1), 0x333333);
    c.text(origin.x + 8, sy + 3, "kiro · jsh", 0x8a8a8a, &a.font);
    c.text(origin.right() - 8 - 5 * CELL_W, sy + 3, "80x25", 0x8a8a8a, &a.font);
}

fn act(ui: &mut Ui, action: Action) {
    match action {
        Action::None => {}
        Action::Click { id, x, y } | Action::DragTo { id, x, y } if ui.prefs.win == Some(id) => {
            prefs::pointer(ui, x, y, matches!(action, Action::DragTo { .. }));
        }
        Action::Click { id, x, y } | Action::DragTo { id, x, y } | Action::Release { id, x, y } | Action::Move { id, x, y } if is_wl(ui, id) => {
            let what = match action {
                Action::Click { .. } => Pointer::Down,
                Action::Release { .. } => Pointer::Up,
                _ => Pointer::Move,
            };
            compositor::pointer(id, what, x, y);
        }
        Action::Wheel { id, dz } if is_wl(ui, id) => compositor::pointer(id, Pointer::Wheel(dz), 0, 0),
        Action::Close(id) if is_wl(ui, id) => compositor::close(id),
        Action::Click { id, x, y } | Action::DragTo { id, x, y } | Action::Release { id, x, y } => {
            let kind = match action {
                Action::Click { .. } => event::CLICK,
                Action::DragTo { .. } => event::DRAG,
                _ => event::RELEASE,
            };
            if let Some(app) = app_of_window(ui, id) {
                app.push(event::at(kind, x, y));
            }
        }
        Action::Move { id, x, y } => {
            if let Some(app) = app_of_window(ui, id) {
                app.push_move(event::at(event::MOVE, x, y));
            }
        }
        Action::Wheel { id, dz } => {
            if let Some(app) = app_of_window(ui, id) {
                app.push(event::wheel(dz));
            }
        }
        Action::Close(id) if prefs::closed(ui, id) => {}
        Action::Close(id) => {
            ui.desktop.remove(id);
            if Some(id) == ui.jyu {
                ui.jyu = None;
            }
            if let Some(app) = app_of_window(ui, id) {
                app.win = None;
                app.push(event::close());
            }
        }
        Action::Open(Item::Jyu) => open_jyu(ui),
        Action::Open(Item::Paint) => {
            open_jyu(ui);
            type_for_jsh(ui, "go paint\n");
        }
        Action::Open(Item::Browser) => {
            // Not on this disk (yet): nothing opens.
            if crate::process::Files::size(disk::files(), TABI).is_none() {
                crate::serial::write_str("tabi: not installed\n");
                return;
            }
            open_jyu(ui);
            type_for_jsh(ui, "go tabi\n");
        }
        Action::Open(Item::Home) => {
            open_jyu(ui);
            type_for_jsh(ui, "cd /jiro/home\nls\n");
        }
        Action::Open(Item::System) => {
            open_jyu(ui);
            type_for_jsh(ui, "cd /jiro/system\nls\n");
        }
        Action::Open(Item::Settings) => prefs::open(ui, None),
        Action::Settings(section) => prefs::open(ui, Some(section)),
        Action::Open(_) => {}
        Action::TaskbarChanged => {
            let mut out = [0u8; kiro::taskbar::FILE_MAX];
            let n = ui.desktop.bar.write(&mut out);
            if disk::files().write(kiro::taskbar::PATH, &out[..n]).is_err() {
                crate::console::program_write("taskbar: settings not saved\n");
            }
        }
        Action::Restart => restart(),
        Action::ShutDown => {
            shut_down();
            open_jyu(ui);
            crate::console::program_write("shut down: not supported on this machine\n");
        }
    }
}

fn open_jyu(ui: &mut Ui) {
    match ui.jyu {
        Some(id) => ui.desktop.raise(id),
        None => {
            ui.jyu = ui.desktop.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", JYU_W, JYU_H);
            unsafe { (*addr_of_mut!(SHOWN)).fill(0) };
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

/// A Wayland client of task `task` maps a toplevel of `w` x `h`: its
/// window's id (made to fit the screen; `wl_show` tells the size).
pub fn wl_open(task: u32, title: &str, w: i32, h: i32) -> Option<u32> {
    let ui = ui().filter(|ui| !ui.text)?;
    let title = if reserved_title(title) || title.trim().is_empty() { "app" } else { title };
    let slot = ui.apps.iter().position(|a| a.is_none())?;
    let (w, h) = ui.desktop.app_size(w.clamp(desktop::APP_MIN_W, desktop::APP_MAX_W) as i64, h.clamp(desktop::APP_MIN_H, desktop::APP_MAX_H) as i64)?;
    let (pixels, pages) = pixels_for(w, h)?;
    let added = if sched::started_by_jsh_within(task, FOCUS_MS) {
        ui.desktop.add(Owner::Task(task), Kind::App, title, w, h)
    } else {
        ui.desktop.add_behind(Owner::Task(task), Kind::App, title, w, h)
    };
    let Some(win) = added else {
        let frames = process::frames();
        for k in 0..pages {
            frames.free(pixels + k * PAGE);
        }
        return None;
    };
    ui.apps[slot] = Some(App { task, wl: true, win: Some(win), w, h, pixels, pages, events: [0; EVENTS], head: 0, len: 0 });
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
}

pub fn wl_retitle(win: u32, title: &str) {
    let Some(ui) = ui() else { return };
    if is_wl(ui, win) && !reserved_title(title) && !title.trim().is_empty() {
        ui.desktop.set_title(win, title);
    }
}

/// A Wayland window's new content: `view`'s pixels (ARGB or XRGB, 4
/// bytes each), copied out of the client's memfd. The window takes the
/// buffer's size as far as the screen allows; what does not fit is cut.
pub fn wl_show(win: u32, view: &kiro::wl::server::View) -> bool {
    let Some(ui) = ui() else { return false };
    let Some(slot) = ui.apps.iter().position(|a| matches!(a, Some(a) if a.wl && a.win == Some(win))) else { return false };
    let app = ui.apps[slot].as_mut().unwrap();
    if (view.w, view.h) != (app.w, app.h) {
        let Some((w, h)) = ui.desktop.resize(win, view.w, view.h) else { return false };
        if (w, h) != (app.w, app.h) {
            let Some((pixels, pages)) = pixels_for(w, h) else { return false };
            app.free();
            (app.pixels, app.pages, app.w, app.h) = (pixels, pages, w, h);
        }
    }
    let px = app.pixels();
    let (w, rows) = (view.w.min(app.w) as usize, view.h.min(app.h) as usize);
    let mem = view.mem;
    for y in 0..app.h as usize {
        let line = &mut px[y * app.w as usize..(y + 1) * app.w as usize];
        if y >= rows {
            line.fill(0);
            continue;
        }
        let at = view.offset + y as u64 * view.stride as u64;
        // SAFETY: the row's own pixels, as bytes.
        let bytes = unsafe { core::slice::from_raw_parts_mut(line.as_mut_ptr() as *mut u8, w * 4) };
        crate::lx::memfd::copy(mem.id, mem.gen, at, bytes, false);
        for p in line[..w].iter_mut() {
            *p &= 0x00FF_FFFF;
        }
        line[w..].fill(0);
    }
    let r = Rect::new(0, 0, app.w, app.h);
    ui.desktop.content_changed(win, r);
    true
}

/// Titles a program may not use: they would pass for jyu.
fn reserved_title(title: &str) -> bool {
    title.trim_start().get(..3).is_some_and(|t| t.eq_ignore_ascii_case("jyu"))
}

/// Syscall `window(w, h, title)` from task `task`. False with no graphics
/// screen, a second window, a size out of range, a title starting with
/// "jyu", or no room. A window larger than the screen holds is made
/// smaller (`window_size` tells). The window takes the keys only if jsh
/// started the program a moment ago.
pub fn open_window(task: u32, w: i64, h: i64, title: &str) -> bool {
    let Some(ui) = ui() else { return false };
    if ui.text || app_of_task(ui, task).is_some() || reserved_title(title) {
        return false;
    }
    let Some((w, h)) = ui.desktop.app_size(w, h) else { return false };
    let Some(slot) = ui.apps.iter().position(|a| a.is_none()) else { return false };
    let pages = (w * h * 4) as u64;
    let pages = pages.div_ceil(PAGE);
    let Some(pixels) = process::frames().alloc_contiguous(pages) else { return false };
    let kind = match sched::program_of(task) {
        Some("paint") => Kind::Paint,
        Some("tabi") => Kind::Browser,
        _ => Kind::App,
    };
    let added = if sched::started_by_jsh_within(task, FOCUS_MS) {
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
    let app = App { task, wl: false, win: Some(win), w, h, pixels, pages, events: [0; EVENTS], head: 0, len: 0 };
    app.pixels().fill(0);
    ui.apps[slot] = Some(app);
    sched::wake_jsh();
    true
}

/// Syscall `draw(pixels)`: the window's new content, w * h pixels of 4
/// bytes (blue, green, red, unused), row after row.
pub fn draw_window(task: u32, data: &[u8]) -> bool {
    let Some(ui) = ui() else { return false };
    let Some(app) = app_of_task(ui, task) else { return false };
    let Some(win) = app.win else { return false };
    let px = app.pixels();
    if data.len() < px.len() * 4 {
        return false;
    }
    for (p, b) in px.iter_mut().zip(data.chunks_exact(4)) {
        *p = u32::from_le_bytes([b[0], b[1], b[2], 0]);
    }
    let r = Rect::new(0, 0, app.w, app.h);
    ui.desktop.content_changed(win, r);
    sched::wake_jsh();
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
    ui().and_then(|ui| app_of_task(ui, task)).map_or(0, |a| a.pop())
}

/// Task `task` ended: its window goes.
pub fn task_ended(task: u32) {
    let Some(ui) = ui() else { return };
    for slot in ui.apps.iter_mut() {
        if matches!(slot, Some(a) if a.task == task && !a.wl) {
            let app = slot.take().unwrap();
            if let Some(win) = app.win {
                ui.desktop.remove(win);
            }
            app.free();
            sched::wake_jsh();
        }
    }
}

/// A key typed while a program's window has the focus goes to it. True if
/// it did. Ctrl+C always stays with jsh, so the user can stop a program.
pub fn key(k: Key) -> bool {
    let Some(ui) = ui() else { return false };
    if ui.gate.is_some() {
        gate_key(ui, k);
        return true;
    }
    if k == Key::CtrlC {
        return false;
    }
    let Some(id) = ui.desktop.focused() else { return false };
    let Some(app) = app_of_window(ui, id) else { return false };
    app.push(event::key(k));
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
                    open_desktop(ui);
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
        Some(Gate::Login(l, _)) => match l.click(x, y) {
            Some(Power::Restart) => restart(),
            Some(Power::ShutDown) => shut_down(),
            None => {}
        },
        Some(Gate::Installer(i, _)) => {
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
                kiro::region::apply(&r);
                use core::fmt::Write as _;
                let mut log = crate::serial::Serial;
                let _ = writeln!(log, "region: {} {}", kiro::keymap::name(r.keyboard), r.zone_name());
            }
        }
    }
    ui.desktop.damage(installer::area());
}

fn refused(r: Refused) -> &'static str {
    match r {
        Refused::TooSmall => "the disk is too small",
        Refused::NoBootFiles => "the boot files are missing",
        Refused::BootFilesTooBig => "the boot files are too big",
    }
}

/// Moves the install on, once step 3 is drawn.
fn install_step(ui: &mut Ui) {
    let Some(Gate::Installer(i, ata)) = &mut ui.gate else { return };
    // SAFETY: only poll, in jsh's task, uses RUN.
    let run = run();
    match run {
        Run::None => return,
        Run::Starting => {
            if !ui.pending.is_empty() {
                return;
            }
            *run = Run::None;
            // Language, keyboard and time zone: in the files copied over.
            let mut out = [0u8; kiro::region::FILE_MAX];
            let n = i.region().write(&mut out);
            // Without it the installed jiro would start in US QWERTY, and a
            // password typed in another layout would no longer match.
            if disk::files().write(kiro::region::PATH, &out[..n]).is_err() {
                i.clear_passwords();
                log_failure("the keyboard layout was not saved");
                i.fail("the keyboard layout was not saved");
                return;
            }
            crate::serial::write_str("installer: region saved\n");
            let mut salt = [0u8; 16];
            crate::rng::bytes(&mut salt);
            let made = account::make(i.name(), i.password(), salt);
            i.clear_passwords();
            let started = match (made, *ata) {
                // The table's memory is taken only for an install that goes.
                (Ok(account), Some(ata)) => match disk::target_table() {
                    Some(table) => {
                        let n = ata.sectors();
                        let start = kiro::mbr::JFS_START;
                        let target = Drive::Part { ata, start, sectors: n.saturating_sub(start) };
                        install::Job::new(Drive::Ata(ata), target, table, account, disk::files()).map_err(refused)
                    }
                    None => Err("no memory for the new disk"),
                },
                (Err(_), _) => Err("the account is not valid"),
                (Ok(_), None) => Err("no disk"),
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
    ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
}

fn restart() {
    unsafe { outb(0x64, 0xFE) };
}

/// QEMU (new and old) and Bochs; real machines need ACPI (later). Returns
/// if the machine is still on.
fn shut_down() {
    unsafe {
        outw(0x604, 0x2000);
        outw(0xB004, 0x2000);
    }
}
