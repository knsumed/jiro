//! The Wayland compositor: Linux programs connect to /arcane/run/wayland-0
//! (with libwayland-client, as on Linux) and get windows on arcane's
//! desktop.
//!
//! The protocol is `jinxed::wl::server` (tables made from the official
//! protocol files); here are its connections and what it asks of jinxed:
//! windows (`ui`), pixels read from the programs' memfds, the keymap, the
//! keys and the pointer. A client's state is in frames of its own, taken
//! when it connects and given back when its socket goes.

use core::ptr::addr_of_mut;

use jinxed::gfx::Rect;
use jinxed::keymap::{self, LAYOUTS};
use jinxed::linux::fds::Fd;
use jinxed::memory::PAGE;
use jinxed::wl::keys::Keys;
use jinxed::wl::server::{Client, FdRef, Host, Layer, View, MAX_LAYERS};

use crate::lx::io::Seen;
use crate::lx::{memfd, sock};
use crate::process::{self, Files};
use crate::{disk, sched, ui};

pub const SOCKET: &str = jinxed::linux::abi::WAYLAND_SOCKET;
pub const RUNTIME_DIR_ENV: &[u8] = b"XDG_RUNTIME_DIR=/arcane/run";

const MAX_CLIENTS: usize = 8;
/// Of those, an application kept apart may have.
const APART_CLIENTS: usize = 4;
/// Frame callbacks are answered at most this often: as often as the
/// desktop is drawn (`ui`'s FRAME_MS).
const FRAME_MS: u64 = 20;
/// The keymaps (XKB text, made by tools/make-keymaps.sh): the part all
/// layouts share, then the layout's symbols. By `keymap::LAYOUTS`.
const KEYS: &str = "/arcane/system/xkb/keys.xkb";
const SYMBOLS: [&str; LAYOUTS.len()] = [
    "/arcane/system/xkb/us.xkb",
    "/arcane/system/xkb/uk.xkb",
    "/arcane/system/xkb/fr.xkb",
    "/arcane/system/xkb/de.xkb",
    "/arcane/system/xkb/es.xkb",
];
const KEYMAP_MAX: u32 = 1 << 20;

#[derive(Clone, Copy)]
struct Conn {
    used: bool,
    /// The client's end of the connection.
    sock: u8,
    gen: u16,
    task: u32,
    /// The frames of its `Client`.
    frames: u64,
}

const NO_CONN: Conn = Conn { used: false, sock: 0, gen: 0, task: 0, frames: 0 };

struct State {
    conns: [Conn; MAX_CLIENTS],
    keys: Keys,
    /// Each layout's keymap memfd and its size (NUL included), made when
    /// first asked for and kept for good.
    keymaps: [Option<(u8, u16, u32)>; LAYOUTS.len()],
    /// The layout the clients have.
    layout: usize,
    last_tick: u64,
    /// The desktop window with the keys, if it is a client's.
    focus: Option<u32>,
    /// Windows' pixels: copied at most once a frame (a client may commit
    /// many times in one message).
    shows: [Show; MAX_SHOWS],
    /// Windows whose client was asked to close them.
    asked: [u32; MAX_SHOWS],
}

#[derive(Clone, Copy)]
struct Show {
    win: u32,
    /// Copied since the last tick.
    copied: bool,
    /// The newest picture, to draw at the next tick: the window's size
    /// and its first `later` layers.
    later: usize,
    w: i32,
    h: i32,
    layers: [Layer; MAX_LAYERS],
    /// What changed in all the pictures since the last copy.
    dirty: Rect,
}

const MAX_SHOWS: usize = jinxed::desktop::MAX_WINDOWS;
const NO_VIEW: View = View { mem: FdRef::NONE, offset: 0, w: 0, h: 0, stride: 0, format: 0 };
const NO_SHOW: Show = Show { win: 0, copied: false, later: 0, w: 0, h: 0, layers: [Layer { view: NO_VIEW, x: 0, y: 0 }; MAX_LAYERS], dirty: Rect::EMPTY };

static mut STATE: State = State {
    conns: [NO_CONN; MAX_CLIENTS],
    keys: Keys::new(),
    keymaps: [None; LAYOUTS.len()],
    layout: 0,
    last_tick: 0,
    focus: None,
    shows: [NO_SHOW; MAX_SHOWS],
    asked: [0; MAX_SHOWS],
};

fn state() -> &'static mut State {
    // SAFETY: one CPU, jinxed code runs with interrupts off.
    unsafe { &mut *addr_of_mut!(STATE) }
}

fn pages() -> u64 {
    (core::mem::size_of::<Client>() as u64).div_ceil(PAGE)
}

fn client(c: &Conn) -> &'static mut Client {
    // SAFETY: frames taken for this client in `connect`, zeroed then
    // reset, until `disconnect`.
    unsafe { &mut *(process::frame_ptr(c.frames) as *mut Client) }
}

fn time() -> u32 {
    sched::now_ms() as u32
}

/// What the protocol asks of jinxed, for the client of task `task`.
struct Jinxed {
    task: u32,
}

fn title(t: &[u8]) -> &str {
    match core::str::from_utf8(t) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&t[..e.valid_up_to()]).unwrap_or(""),
    }
}

impl Host for Jinxed {
    fn open(&mut self, t: &[u8], w: i32, h: i32) -> u32 {
        ui::wl_open(self.task, title(t), w, h).unwrap_or(0)
    }

    fn close(&mut self, win: u32) {
        ui::wl_close(win);
        let st = state();
        if st.focus == Some(win) {
            st.focus = None;
        }
        for s in st.shows.iter_mut().filter(|s| s.win == win) {
            *s = NO_SHOW;
        }
        for a in st.asked.iter_mut().filter(|a| **a == win) {
            *a = 0;
        }
    }

    fn retitle(&mut self, win: u32, t: &[u8]) {
        ui::wl_retitle(win, title(t));
    }

    fn show(&mut self, win: u32, w: i32, h: i32, layers: &[Layer], dirty: Rect) -> bool {
        let shows = &mut state().shows;
        let Some(s) = shows.iter().position(|s| s.win == win).or_else(|| shows.iter().position(|s| s.win == 0)) else {
            return false;
        };
        let s = &mut shows[s];
        s.win = win;
        if s.copied {
            let n = layers.len().min(MAX_LAYERS);
            s.layers[..n].copy_from_slice(&layers[..n]);
            (s.later, s.w, s.h) = (n.max(1), w, h);
            s.dirty = s.dirty.union(dirty);
            return true;
        }
        s.copied = true;
        ui::wl_show(win, w, h, layers, dirty)
    }

    fn keep(&mut self, f: FdRef) -> bool {
        f.is_mem() && memfd::keep(f.id, f.gen)
    }

    fn release(&mut self, f: FdRef) {
        if f.is_mem() {
            memfd::drop(f.id, f.gen);
        }
    }

    fn keymap(&mut self) -> Option<(FdRef, u32)> {
        let st = state();
        let i = layout();
        if st.keymaps[i].is_none() {
            // Without its file: US, as before layouts.
            st.keymaps[i] = load_keymap(SYMBOLS[i]).or_else(|| load_keymap(SYMBOLS[0]));
        }
        st.keymaps[i].map(|(id, gen, size)| (FdRef::mem(id, gen), size))
    }

    fn screen(&self) -> (i32, i32) {
        (jinxed::desktop::w(), jinxed::desktop::h())
    }
}

/// The layout the keyboard types with, in `LAYOUTS`.
fn layout() -> usize {
    let l = keymap::current();
    LAYOUTS.iter().position(|x| x.0 == l).unwrap_or(0)
}

/// A keymap in a sealed memfd (clients map it read-only).
fn load_keymap(symbols: &str) -> Option<(u8, u16, u32)> {
    let files = disk::files();
    let mut size = 0;
    for path in [KEYS, symbols] {
        size += files.size(path).filter(|&s| s > 0 && s < KEYMAP_MAX)?;
    }
    let (id, gen) = memfd::new(size as u64 + 1).ok()?;
    let mut buf = [0u8; 512];
    let mut to = 0;
    for path in [KEYS, symbols] {
        let mut at = 0;
        loop {
            let n = files.read(path, at, &mut buf).ok()?;
            if n == 0 {
                break;
            }
            if memfd::copy(id, gen, to as u64, &mut buf[..n], true) < n {
                return None;
            }
            at += n as u32;
            to += n as u32;
        }
    }
    // The NUL at the end (the size counts it).
    memfd::copy(id, gen, size as u64, &mut [0], true);
    memfd::keep(id, gen);
    let all = memfd::SEAL_SHRINK | memfd::SEAL_GROW | memfd::SEAL_WRITE | memfd::SEAL_SEAL;
    memfd::add_seals(id, gen, all, false).ok()?;
    Some((id, gen, size + 1))
}

/// A program connected to the compositor's socket: `sock` is its end.
/// The client's number, `None` if there is no room.
pub fn connect(sock: u8, gen: u16, task: u32) -> Option<u8> {
    let st = state();
    let flat = |task| sched::slot_of(task).map_or(0, crate::lx::answered_by);
    let its = flat(task);
    if its != 0 && st.conns.iter().filter(|c| c.used && flat(c.task) == its).count() >= APART_CLIENTS {
        return None;
    }
    let i = st.conns.iter().position(|c| !c.used)?;
    let frames = process::frames().alloc_contiguous(pages())?;
    // SAFETY: frames just taken, `pages()` of them.
    unsafe { core::ptr::write_bytes(process::frame_ptr(frames), 0, (pages() * PAGE) as usize) };
    st.conns[i] = Conn { used: true, sock, gen, task, frames };
    let c = client(&st.conns[i]);
    c.reset();
    c.first_size = ui::wl_first_size();
    Some(i as u8)
}

fn conn(c: u8) -> Option<Conn> {
    state().conns.get(c as usize).copied().filter(|c| c.used)
}

/// Bytes and files client `c` sent. Returns how many bytes it took.
pub fn receive(c: u8, data: &[u8], fds: &[Fd]) -> Result<usize, i64> {
    let Some(k) = conn(c) else { return Err(-jinxed::linux::abi::EPIPE) };
    let mut refs = [FdRef::NONE; 28];
    for (r, f) in refs.iter_mut().zip(fds) {
        if let Fd::Mem { id, gen, .. } = *f {
            *r = FdRef::mem(id, gen);
        }
    }
    let cl = client(&k);
    let n = cl.receive(&mut Jinxed { task: k.task }, data, &refs[..fds.len().min(28)]);
    if cl.waiting() {
        // jsh's loop answers frame callbacks: it may be asleep.
        sched::wake_jsh();
    }
    flush(c);
    Ok(n)
}

/// Sends what client `c` has waiting, as far as its socket takes it; a
/// client that made a protocol error is cut off once its error is out.
pub fn flush(c: u8) {
    let Some(k) = conn(c) else { return };
    let cl = client(&k);
    loop {
        let (bytes, fds) = cl.pending();
        if bytes.is_empty() {
            break;
        }
        // One message carries one file (the keymap): a small array, as
        // kernel stacks are small.
        let mut files = [Fd::Free; 4];
        for (f, (r, _)) in files.iter_mut().zip(fds) {
            *f = Fd::Mem { id: r.id, gen: r.gen, pos: 0, ro: false };
        }
        let nfds = fds.len();
        match sock::deliver(k.sock, k.gen, bytes, &files[..nfds.min(4)]) {
            Some(n) if n > 0 => cl.sent(n, nfds),
            _ => break,
        }
    }
    if cl.dead && cl.pending().0.is_empty() {
        sock::hang_up(k.sock, k.gen);
        disconnect(c);
    }
}

/// Client `c`'s socket went (or it was cut off): its windows close, its
/// pools are given back and its frames freed.
pub fn disconnect(c: u8) {
    let Some(k) = conn(c) else { return };
    client(&k).end(&mut Jinxed { task: k.task });
    let fa = process::frames();
    for p in 0..pages() {
        fa.free(k.frames + p * PAGE);
    }
    state().conns[c as usize] = NO_CONN;
}

/// The memfds the clients' messages carry (pools are kept by `keep`).
pub fn mark(seen: &mut Seen) {
    for k in state().conns.iter().filter(|c| c.used) {
        for f in client(k).held() {
            seen.mem_held(f.id, f.gen);
        }
    }
}

/// The client showing window `win`.
fn owner(win: u32) -> Option<u8> {
    let st = state();
    (0..MAX_CLIENTS).find(|&i| st.conns[i].used && client(&st.conns[i]).has_window(win)).map(|i| i as u8)
}

/// Frame callbacks, at most every FRAME_MS; then everything waiting goes
/// out.
pub fn poll(now: u64) {
    let st = state();
    if st.layout != layout() {
        st.layout = layout();
        for k in st.conns.iter().filter(|c| c.used) {
            client(k).new_keymap(&mut Jinxed { task: k.task });
        }
    }
    if now >= st.last_tick + FRAME_MS {
        st.last_tick = now;
        for s in st.shows.iter_mut().filter(|s| s.win != 0) {
            s.copied = s.later > 0;
            if s.later > 0 {
                let n = core::mem::take(&mut s.later);
                ui::wl_show(s.win, s.w, s.h, &s.layers[..n], core::mem::replace(&mut s.dirty, Rect::EMPTY));
            }
        }
        for k in st.conns.iter().filter(|c| c.used) {
            client(k).tick(now as u32);
        }
    }
    for c in 0..MAX_CLIENTS as u8 {
        flush(c);
    }
}

/// The screen has another size: the clients' outputs are told.
pub fn screen_changed() {
    for (c, k) in state().conns.iter().enumerate().filter(|(_, c)| c.used) {
        let cl = client(k);
        cl.first_size = ui::wl_first_size();
        cl.new_screen(&Jinxed { task: k.task });
        flush(c as u8);
    }
}

/// When `poll` has frame callbacks to answer or pixels to copy.
pub fn next_due() -> Option<u64> {
    let st = state();
    let later = st.shows.iter().any(|s| s.later > 0);
    (later || st.conns.iter().filter(|c| c.used).any(|k| client(k).waiting())).then_some(st.last_tick + FRAME_MS)
}

/// What the pointer did in a client's window.
pub enum Pointer {
    Move,
    /// Which button (0: left, then right, middle, back, forward), and
    /// whether it went down.
    Button(u8, bool),
    /// Clicks, and whether it is the wheel for sideways.
    Wheel(i32, bool),
}

/// Linux's numbers of the buttons go on from the left one's.
const BTN_LEFT: u32 = 0x110;

/// The pointer in window `win`, at `x, y` in its content.
pub fn pointer(win: u32, what: Pointer, x: i32, y: i32) {
    let Some(c) = owner(win) else { return };
    let st = state();
    // The others lose it.
    for (i, k) in st.conns.iter().enumerate() {
        if k.used && i != c as usize {
            client(k).pointer_leave();
        }
    }
    let cl = client(&st.conns[c as usize]);
    match what {
        Pointer::Move => cl.pointer_motion(win, x, y, time()),
        Pointer::Button(n, down) => cl.pointer_button(win, x, y, BTN_LEFT + n as u32, down, time()),
        Pointer::Wheel(d, sideways) => cl.pointer_wheel(win, d, sideways, time()),
    }
    flush(c);
}

/// The maximize button of window `win`: its client is asked to draw it at
/// `w` x `h`.
pub fn size(win: u32, w: i32, h: i32, full: bool) {
    let Some(c) = owner(win) else { return };
    client(&state().conns[c as usize]).size(win, w, h, full);
    flush(c);
}

/// The user closed window `win`: its client is asked to. Asked twice, it
/// is cut off (a program that ignores the close button loses its windows).
pub fn close(win: u32) {
    let Some(c) = owner(win) else { return };
    let st = state();
    let k = st.conns[c as usize];
    if st.asked.contains(&win) {
        sock::hang_up(k.sock, k.gen);
        disconnect(c);
        return;
    }
    if let Some(a) = st.asked.iter_mut().find(|a| **a == 0) {
        *a = win;
    }
    client(&k).close(win);
    flush(c);
}

/// The desktop window with the keys is now `win`.
pub fn focus(win: Option<u32>) {
    let st = state();
    let win = win.filter(|w| owner(*w).is_some());
    if st.focus == win {
        return;
    }
    st.focus = win;
    for c in 0..MAX_CLIENTS {
        if st.conns[c].used {
            client(&st.conns[c]).focus(win);
            flush(c as u8);
        }
    }
}

/// A scancode from the keyboard: true if it is a client's (its window has
/// the keys), false if it goes on to arcane.
pub fn scancode(b: u8) -> bool {
    let st = state();
    let change = st.keys.feed(b);
    let Some(win) = st.focus else { return false };
    let Some(c) = owner(win) else {
        st.focus = None;
        return false;
    };
    if let Some(k) = change {
        client(&st.conns[c as usize]).key(k.code, k.down, k.mods, time());
        flush(c);
    }
    true
}
