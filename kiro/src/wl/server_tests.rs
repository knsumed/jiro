//! A client session against the compositor, with a fake kiro.

use super::proto::*;
use super::server::*;
use super::wire::{self, Arg};

#[derive(Default)]
struct FakeHost {
    windows: Vec<(u32, Vec<u8>, i32, i32)>,
    closed: Vec<u32>,
    shown: Vec<(u32, View)>,
    kept: Vec<FdRef>,
    released: Vec<FdRef>,
}

impl Host for FakeHost {
    fn open(&mut self, title: &[u8], w: i32, h: i32) -> u32 {
        let id = 100 + self.windows.len() as u32;
        self.windows.push((id, title.to_vec(), w, h));
        id
    }
    fn close(&mut self, win: u32) {
        self.closed.push(win);
    }
    fn retitle(&mut self, win: u32, title: &[u8]) {
        if let Some(w) = self.windows.iter_mut().find(|w| w.0 == win) {
            w.1 = title.to_vec();
        }
    }
    fn show(&mut self, win: u32, view: &View) -> bool {
        self.shown.push((win, *view));
        true
    }
    fn keep(&mut self, f: FdRef) -> bool {
        if f.is_mem() {
            self.kept.push(f);
        }
        f.is_mem()
    }
    fn release(&mut self, f: FdRef) {
        self.released.push(f);
    }
    fn keymap(&mut self) -> Option<(FdRef, u32)> {
        Some((FdRef::mem(9, 1), 1234))
    }
    fn screen(&self) -> (i32, i32) {
        (1280, 800)
    }
}

/// An event as the client reads it: object, opcode, and its args (as
/// numbers or bytes) decoded with the event's signature.
#[derive(Debug, Clone)]
struct Ev {
    iface: u16,
    opcode: u16,
    uints: Vec<u32>,
    strs: Vec<Vec<u8>>,
    arrays: Vec<Vec<u8>>,
}

struct Session {
    c: Box<Client>,
    host: FakeHost,
    /// What the client knows each id is.
    ifaces: std::collections::HashMap<u32, u16>,
    events: Vec<Ev>,
    fds: Vec<FdRef>,
    /// The registry's globals: name and interface.
    globals: Vec<(u32, Vec<u8>)>,
}

fn new_client() -> Box<Client> {
    // As kiro does: zeroed memory, then reset.
    let layout = std::alloc::Layout::new::<Client>();
    let mut c = unsafe { Box::from_raw(std::alloc::alloc_zeroed(layout) as *mut Client) };
    c.reset();
    c
}

impl Session {
    fn new() -> Session {
        let mut ifaces = std::collections::HashMap::new();
        ifaces.insert(1, wl_display::ID);
        Session { c: new_client(), host: FakeHost::default(), ifaces, events: vec![], fds: vec![], globals: vec![] }
    }

    fn req(&mut self, object: u32, opcode: u16, args: &[Arg], fds: &[FdRef]) {
        let mut buf = [0u8; 4096];
        let n = wire::encode(&mut buf, object, opcode, args).unwrap();
        // New typed objects become known to the client.
        let iface = self.ifaces[&object];
        let m = &INTERFACES[iface as usize].requests[opcode as usize];
        let mut k = 0;
        for t in m.args {
            if let Ty::NewId { iface: Some(i) } = t {
                if let Arg::NewId(id) = args[k] {
                    self.ifaces.insert(id, *i);
                }
            }
            k += 1;
        }
        let taken = self.c.receive(&mut self.host, &buf[..n], fds);
        assert_eq!(taken, n);
        self.read();
    }

    fn bind(&mut self, name: u32, iface: u16, version: u32, id: u32) {
        let n = INTERFACES[iface as usize].name.as_bytes();
        self.ifaces.insert(id, iface);
        self.req(2, wl_registry::REQ_BIND, &[Arg::Uint(name), Arg::Str(Some(n)), Arg::Uint(version), Arg::NewId(id)], &[]);
    }

    /// Reads every event waiting, as libwayland would.
    fn read(&mut self) {
        loop {
            let (bytes, fds) = self.c.pending();
            if bytes.is_empty() {
                break;
            }
            let (bytes, nf) = (bytes.to_vec(), fds.len());
            self.fds.extend(fds.iter().map(|f| f.0));
            self.c.sent(bytes.len(), nf);
            let mut at = 0;
            while at < bytes.len() {
                let h = wire::header(&bytes[at..]).unwrap();
                let iface = *self.ifaces.get(&h.object).unwrap_or_else(|| panic!("event for unknown object {}", h.object));
                let m = &INTERFACES[iface as usize].events[h.opcode as usize];
                let a = wire::decode(&bytes[at + 8..at + h.size], m.args, 8).unwrap();
                let mut ev = Ev { iface, opcode: h.opcode, uints: vec![], strs: vec![], arrays: vec![] };
                for x in a.as_slice() {
                    match *x {
                        Arg::Uint(v) => ev.uints.push(v),
                        Arg::Int(v) | Arg::Fixed(v) => ev.uints.push(v as u32),
                        Arg::Object(v) | Arg::NewId(v) => ev.uints.push(v),
                        Arg::Str(s) => ev.strs.push(s.unwrap_or(b"").to_vec()),
                        Arg::Array(b) => ev.arrays.push(b.to_vec()),
                        Arg::Fd(_) => {}
                    }
                }
                if iface == wl_registry::ID && h.opcode == wl_registry::EV_GLOBAL {
                    self.globals.push((ev.uints[0], ev.strs[0].clone()));
                }
                if iface == wl_display::ID && h.opcode == wl_display::EV_DELETE_ID {
                    self.ifaces.remove(&ev.uints[0]);
                }
                self.events.push(ev);
                at += h.size;
            }
        }
    }

    fn take(&mut self) -> Vec<Ev> {
        std::mem::take(&mut self.events)
    }

    fn has(&self, iface: u16, opcode: u16) -> Option<&Ev> {
        self.events.iter().find(|e| e.iface == iface && e.opcode == opcode)
    }

    /// The registry, as id 2.
    fn start(&mut self) {
        self.req(1, wl_display::REQ_GET_REGISTRY, &[Arg::NewId(2)], &[]);
    }

    fn global(&self, iface: u16) -> u32 {
        let name = INTERFACES[iface as usize].name.as_bytes();
        self.globals.iter().find(|g| g.1 == name).map(|g| g.0).unwrap()
    }
}

const COMP: u32 = 3;
const SHM: u32 = 4;
const WM: u32 = 5;
const SURF: u32 = 6;
const XDG: u32 = 7;
const TOP: u32 = 8;
const POOL: u32 = 9;
const BUF: u32 = 10;

/// A client with a toplevel configured and acked, and a 4x3 buffer in a
/// memfd pool.
fn window_session() -> Session {
    let mut s = Session::new();
    s.start();
    let (gc, gs, gw) = (s.global(wl_compositor::ID), s.global(wl_shm::ID), s.global(xdg_wm_base::ID));
    s.bind(gc, wl_compositor::ID, 4, COMP);
    s.bind(gs, wl_shm::ID, 1, SHM);
    s.bind(gw, xdg_wm_base::ID, 5, WM);
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(SURF)], &[]);
    s.req(WM, xdg_wm_base::REQ_GET_XDG_SURFACE, &[Arg::NewId(XDG), Arg::Object(SURF)], &[]);
    s.req(XDG, xdg_surface::REQ_GET_TOPLEVEL, &[Arg::NewId(TOP)], &[]);
    s.req(TOP, xdg_toplevel::REQ_SET_TITLE, &[Arg::Str(Some(b"simple-shm"))], &[]);
    s.take();
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let serial = s.has(xdg_surface::ID, xdg_surface::EV_CONFIGURE).expect("first configure").uints[0];
    assert!(s.has(xdg_toplevel::ID, xdg_toplevel::EV_CONFIGURE).is_some());
    assert!(s.host.windows.is_empty(), "no window before a buffer");
    s.req(XDG, xdg_surface::REQ_ACK_CONFIGURE, &[Arg::Uint(serial)], &[]);
    s.req(SHM, wl_shm::REQ_CREATE_POOL, &[Arg::NewId(POOL), Arg::Fd(0), Arg::Int(4096)], &[FdRef::mem(3, 7)]);
    s.req(POOL, wl_shm_pool::REQ_CREATE_BUFFER, &[Arg::NewId(BUF), Arg::Int(0), Arg::Int(4), Arg::Int(3), Arg::Int(16), Arg::Uint(wl_shm::FORMAT_XRGB8888)], &[]);
    s.take();
    s
}

#[test]
fn the_registry_lists_what_is_handled() {
    let mut s = Session::new();
    s.start();
    let names: Vec<_> = s.events.iter().map(|e| String::from_utf8(e.strs[0].clone()).unwrap()).collect();
    for want in ["wl_compositor", "wl_shm", "wl_seat", "wl_output", "xdg_wm_base", "zxdg_decoration_manager_v1", "wl_subcompositor", "wl_data_device_manager"] {
        assert!(names.iter().any(|n| n == want), "{want} offered");
    }
    // Never more than the protocol files know.
    for e in &s.events {
        let i = find(&e.strs[0]).unwrap();
        assert!(e.uints[1] <= INTERFACES[i as usize].version);
    }
}

#[test]
fn sync_is_answered_and_its_id_given_back() {
    let mut s = Session::new();
    s.req(1, wl_display::REQ_SYNC, &[Arg::NewId(3)], &[]);
    assert!(s.has(wl_callback::ID, wl_callback::EV_DONE).is_some());
    let del = s.has(wl_display::ID, wl_display::EV_DELETE_ID).unwrap();
    assert_eq!(del.uints, vec![3]);
    // The id can be used again.
    s.req(1, wl_display::REQ_SYNC, &[Arg::NewId(3)], &[]);
    assert!(!s.c.dead);
}

#[test]
fn a_toplevel_becomes_a_window_with_its_title() {
    let mut s = window_session();
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_FRAME, &[Arg::NewId(11)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.host.windows, vec![(100, b"simple-shm".to_vec(), 4, 3)]);
    let (win, v) = s.host.shown[0];
    assert_eq!((win, v.mem, v.w, v.h, v.stride, v.offset), (100, FdRef::mem(3, 7), 4, 3, 16, 0));
    assert!(s.has(wl_buffer::ID, wl_buffer::EV_RELEASE).is_some(), "copied: the buffer comes back");
    assert!(s.has(wl_callback::ID, wl_callback::EV_DONE).is_none(), "frame done only at the tick");
    s.take();
    s.c.tick(77);
    s.read();
    assert_eq!(s.has(wl_callback::ID, wl_callback::EV_DONE).unwrap().uints, vec![77]);
    // A new title reaches the window; closing asks the client.
    s.req(TOP, xdg_toplevel::REQ_SET_TITLE, &[Arg::Str(Some(b"other"))], &[]);
    assert_eq!(s.host.windows[0].1, b"other".to_vec());
    s.c.close(100);
    s.read();
    assert!(s.has(xdg_toplevel::ID, xdg_toplevel::EV_CLOSE).is_some());
    s.req(TOP, xdg_toplevel::REQ_DESTROY, &[], &[]);
    assert_eq!(s.host.closed, vec![100]);
}

#[test]
fn pools_are_kept_until_their_buffers_go() {
    let mut s = window_session();
    assert_eq!(s.host.kept, vec![FdRef::mem(3, 7)]);
    assert_eq!(s.c.held().collect::<Vec<_>>(), vec![FdRef::mem(3, 7)]);
    s.req(POOL, wl_shm_pool::REQ_DESTROY, &[], &[]);
    assert!(s.host.released.is_empty(), "its buffer still uses it");
    s.req(BUF, wl_buffer::REQ_DESTROY, &[], &[]);
    assert_eq!(s.host.released, vec![FdRef::mem(3, 7)]);
    assert_eq!(s.c.held().count(), 0);
}

#[test]
fn bad_requests_end_the_client() {
    // A buffer past its pool's end.
    let mut s = window_session();
    s.req(POOL, wl_shm_pool::REQ_CREATE_BUFFER, &[Arg::NewId(12), Arg::Int(4060), Arg::Int(4), Arg::Int(3), Arg::Int(16), Arg::Uint(wl_shm::FORMAT_XRGB8888)], &[]);
    let e = s.has(wl_display::ID, wl_display::EV_ERROR).expect("an error");
    assert_eq!(e.uints[1], wl_shm::ERROR_INVALID_STRIDE);
    assert!(s.c.dead);

    // An unknown object, a request it doesn't have, a pool without memfd.
    let mut s = Session::new();
    s.ifaces.insert(50, wl_surface::ID);
    s.req(50, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wl_display::ERROR_INVALID_OBJECT);
    let mut s = Session::new();
    let mut buf = [0u8; 8];
    buf[..4].copy_from_slice(&1u32.to_le_bytes());
    buf[4..].copy_from_slice(&(8u32 << 16 | 9).to_le_bytes());
    s.c.receive(&mut s.host, &buf, &[]);
    s.read();
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wl_display::ERROR_INVALID_METHOD);
    let mut s = window_session();
    s.req(SHM, wl_shm::REQ_CREATE_POOL, &[Arg::NewId(12), Arg::Fd(0), Arg::Int(4096)], &[FdRef::NONE]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wl_shm::ERROR_INVALID_FD);

    // An xdg_surface for something that is not a surface.
    let mut s = window_session();
    s.req(WM, xdg_wm_base::REQ_GET_XDG_SURFACE, &[Arg::NewId(20), Arg::Object(POOL)], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wl_display::ERROR_INVALID_OBJECT);
    // A subsurface of a surface that already is a toplevel.
    let mut s = window_session();
    let g = s.global(wl_subcompositor::ID);
    s.bind(g, wl_subcompositor::ID, 1, 30);
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(31)], &[]);
    s.req(30, wl_subcompositor::REQ_GET_SUBSURFACE, &[Arg::NewId(32), Arg::Object(SURF), Arg::Object(31)], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wl_subcompositor::ERROR_BAD_SURFACE);

    // A buffer before the first configure.
    let mut s = window_session();
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(20)], &[]);
    s.req(WM, xdg_wm_base::REQ_GET_XDG_SURFACE, &[Arg::NewId(21), Arg::Object(20)], &[]);
    s.req(21, xdg_surface::REQ_GET_TOPLEVEL, &[Arg::NewId(22)], &[]);
    s.req(20, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(20, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], xdg_surface::ERROR_UNCONFIGURED_BUFFER);
}

#[test]
fn binding_checks_name_interface_and_version() {
    let mut s = Session::new();
    s.start();
    let g = s.global(wl_seat::ID);
    s.bind(g, wl_seat::ID, 99, 3);
    assert!(s.c.dead, "a version above the one offered");
    let mut s = Session::new();
    s.start();
    let g = s.global(wl_seat::ID);
    s.bind(g, wl_output::ID, 1, 3);
    assert!(s.c.dead, "the wrong interface");
}

#[test]
fn seat_keyboard_and_pointer() {
    let mut s = window_session();
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let g = s.global(wl_seat::ID);
    s.bind(g, wl_seat::ID, 7, 30);
    assert_eq!(s.has(wl_seat::ID, wl_seat::EV_CAPABILITIES).unwrap().uints[0], 3);
    s.req(30, wl_seat::REQ_GET_KEYBOARD, &[Arg::NewId(31)], &[]);
    let km = s.has(wl_keyboard::ID, wl_keyboard::EV_KEYMAP).unwrap();
    assert_eq!(km.uints, vec![wl_keyboard::KEYMAP_FORMAT_XKB_V1, 1234]);
    assert_eq!(s.fds, vec![FdRef::mem(9, 1)], "the keymap's memfd goes with it");
    s.req(30, wl_seat::REQ_GET_POINTER, &[Arg::NewId(32)], &[]);
    s.take();
    s.c.focus(Some(100));
    s.c.key(30, true, Mods { depressed: 1, locked: 0, changed: true }, 5);
    s.c.pointer_motion(100, 2, 1, 6);
    s.c.pointer_button(100, 2, 1, 0x110, true, 7);
    s.c.focus(None);
    s.read();
    let seq: Vec<_> = s.events.iter().map(|e| (e.iface, e.opcode)).filter(|e| e.0 != wl_pointer::ID || e.1 != wl_pointer::EV_FRAME).collect();
    assert_eq!(seq, vec![
        (wl_keyboard::ID, wl_keyboard::EV_ENTER),
        (wl_keyboard::ID, wl_keyboard::EV_MODIFIERS),
        (wl_keyboard::ID, wl_keyboard::EV_KEY),
        (wl_keyboard::ID, wl_keyboard::EV_MODIFIERS),
        (wl_pointer::ID, wl_pointer::EV_ENTER),
        (wl_pointer::ID, wl_pointer::EV_MOTION),
        (wl_pointer::ID, wl_pointer::EV_MOTION),
        (wl_pointer::ID, wl_pointer::EV_BUTTON),
        (wl_keyboard::ID, wl_keyboard::EV_LEAVE),
    ]);
    let enter = s.has(wl_pointer::ID, wl_pointer::EV_ENTER).unwrap();
    assert_eq!(enter.uints[1..], [SURF, 2 * 256, 256]);
    // Events for a window that is not this client's go nowhere.
    s.take();
    s.c.pointer_motion(999, 1, 1, 8);
    s.read();
    assert!(s.events.is_empty());
}

#[test]
fn decorations_are_jiros() {
    let mut s = window_session();
    let g = s.global(zxdg_decoration_manager_v1::ID);
    s.bind(g, zxdg_decoration_manager_v1::ID, 1, 40);
    s.req(40, zxdg_decoration_manager_v1::REQ_GET_TOPLEVEL_DECORATION, &[Arg::NewId(41), Arg::Object(TOP)], &[]);
    let c = s.has(zxdg_toplevel_decoration_v1::ID, zxdg_toplevel_decoration_v1::EV_CONFIGURE).unwrap();
    assert_eq!(c.uints, vec![zxdg_toplevel_decoration_v1::MODE_SERVER_SIDE]);
}

#[test]
fn the_client_ending_closes_its_windows_and_gives_back_pools() {
    let mut s = window_session();
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.c.windows().collect::<Vec<_>>(), vec![100]);
    // Its wl_surface may not go before its role.
    let mut t = window_session();
    t.req(SURF, wl_surface::REQ_DESTROY, &[], &[]);
    assert_eq!(t.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wl_surface::ERROR_DEFUNCT_ROLE_OBJECT);
    s.c.end(&mut s.host);
    assert_eq!(s.host.closed, vec![100]);
    assert_eq!(s.host.released, vec![FdRef::mem(3, 7)]);
}

#[test]
fn messages_may_arrive_in_pieces() {
    let mut s = Session::new();
    let mut buf = [0u8; 64];
    let n = wire::encode(&mut buf, 1, wl_display::REQ_SYNC, &[Arg::NewId(3)]).unwrap();
    s.ifaces.insert(3, wl_callback::ID);
    for k in 0..n {
        s.c.receive(&mut s.host, &buf[k..k + 1], &[]);
    }
    s.read();
    assert!(s.has(wl_callback::ID, wl_callback::EV_DONE).is_some());
    assert!(!s.c.dead);
}

#[test]
fn a_client_that_never_reads_is_ended() {
    let mut s = Session::new();
    s.ifaces.insert(3, wl_callback::ID);
    for _ in 0..5000 {
        let mut buf = [0u8; 64];
        let n = wire::encode(&mut buf, 1, wl_display::REQ_SYNC, &[Arg::NewId(3)]).unwrap();
        s.c.receive(&mut s.host, &buf[..n], &[]);
    }
    assert!(s.c.dead);
}
