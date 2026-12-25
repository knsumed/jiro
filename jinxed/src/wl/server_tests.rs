//! A client session against the compositor, with a fake jinxed.

use super::proto::*;
use super::server::*;
use super::wire::{self, Arg};
use crate::gfx::Rect;

#[derive(Default)]
struct FakeHost {
    windows: Vec<(u32, Vec<u8>, i32, i32)>,
    closed: Vec<u32>,
    shown: Vec<(u32, i32, i32, Vec<Layer>)>,
    dirty: Vec<Rect>,
    kept: Vec<FdRef>,
    released: Vec<FdRef>,
    /// (0, 0): 1280x800.
    size: (i32, i32),
    /// The memfd that is a 64x48 picture of the GPU's; none: no GPU.
    picture: FdRef,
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
    fn show(&mut self, win: u32, w: i32, h: i32, layers: &[Layer], dirty: Rect) -> bool {
        self.dirty.push(dirty);
        self.shown.push((win, w, h, layers.to_vec()));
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
        if self.size.0 == 0 { (1280, 800) } else { self.size }
    }
    fn gpu(&mut self) -> Option<(FdRef, u32)> {
        self.picture.is_mem().then_some((FdRef::mem(8, 1), 64))
    }
    fn picture(&self, f: FdRef, w: i32, h: i32, offset: u32, stride: u32) -> bool {
        f == self.picture && (w, h, offset, stride) == (64, 48, 0, 256)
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
    // As jinxed does: zeroed memory, then reset.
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
const BUF2: u32 = 12;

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
    for want in ["wl_compositor", "wl_shm", "wl_seat", "wl_output", "xdg_wm_base", "zxdg_decoration_manager_v1", "wl_subcompositor", "wl_data_device_manager", "wp_viewporter"] {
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
    let (win, w, h, ref l) = s.host.shown[0];
    let v = l[0].view;
    assert_eq!((win, w, h, l.len(), l[0].x, l[0].y), (100, 4, 3, 1, 0, 0));
    assert_eq!((v.mem, v.w, v.h, v.stride, v.offset), (FdRef::mem(3, 7), 4, 3, 16, 0));
    assert!(s.has(wl_buffer::ID, wl_buffer::EV_RELEASE).is_none(), "kept while shown");
    // Another buffer takes its place: the first comes back.
    s.req(POOL, wl_shm_pool::REQ_CREATE_BUFFER, &[Arg::NewId(BUF2), Arg::Int(48), Arg::Int(4), Arg::Int(3), Arg::Int(16), Arg::Uint(wl_shm::FORMAT_XRGB8888)], &[]);
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF2), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.has(wl_buffer::ID, wl_buffer::EV_RELEASE).unwrap().uints.len(), 0);
    assert_eq!(s.host.shown[1].3[0].view.offset, 48);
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
    s.c.new_keymap(&mut s.host);
    s.read();
    assert_eq!((s.events.len(), s.fds.len()), (1, 2), "another layout: its keymap");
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
    // Fingers scroll: how far, then that they stopped, on both axes.
    s.take();
    s.c.pointer_glide(100, 0, 12, 8);
    s.c.pointer_glide(100, 0, 0, 9);
    s.read();
    let seq: Vec<_> = s.events.iter().map(|e| (e.opcode, e.uints.clone())).collect();
    let source = (wl_pointer::EV_AXIS_SOURCE, vec![wl_pointer::AXIS_SOURCE_FINGER]);
    let frame = (wl_pointer::EV_FRAME, vec![]);
    let stop = |axis| (wl_pointer::EV_AXIS_STOP, vec![9, axis]);
    assert_eq!(seq, vec![source.clone(), (wl_pointer::EV_AXIS, vec![8, 0, 12 * 256]), frame.clone(), source, stop(1), stop(0), frame]);
    // Events for a window that is not this client's go nowhere.
    s.take();
    s.c.pointer_glide(999, 1, 1, 8);
    s.c.pointer_motion(999, 1, 1, 8);
    s.read();
    assert!(s.events.is_empty());
}

#[test]
fn decorations_are_arcanes() {
    let mut s = window_session();
    let g = s.global(zxdg_decoration_manager_v1::ID);
    s.bind(g, zxdg_decoration_manager_v1::ID, 1, 40);
    s.req(40, zxdg_decoration_manager_v1::REQ_GET_TOPLEVEL_DECORATION, &[Arg::NewId(41), Arg::Object(TOP)], &[]);
    let c = s.has(zxdg_toplevel_decoration_v1::ID, zxdg_toplevel_decoration_v1::EV_CONFIGURE).unwrap();
    assert_eq!(c.uints, vec![zxdg_toplevel_decoration_v1::MODE_SERVER_SIDE]);
    // KDE's protocol, for GTK: told when bound, and for each window.
    let g = s.global(org_kde_kwin_server_decoration_manager::ID);
    s.bind(g, org_kde_kwin_server_decoration_manager::ID, 1, 42);
    let d = s.has(org_kde_kwin_server_decoration_manager::ID, org_kde_kwin_server_decoration_manager::EV_DEFAULT_MODE).unwrap();
    assert_eq!(d.uints, vec![org_kde_kwin_server_decoration_manager::MODE_SERVER]);
    s.req(42, org_kde_kwin_server_decoration_manager::REQ_CREATE, &[Arg::NewId(43), Arg::Object(SURF)], &[]);
    assert!(s.has(org_kde_kwin_server_decoration::ID, org_kde_kwin_server_decoration::EV_MODE).is_some());
    s.take();
    s.req(43, org_kde_kwin_server_decoration::REQ_REQUEST_MODE, &[Arg::Uint(1)], &[]);
    let m = s.has(org_kde_kwin_server_decoration::ID, org_kde_kwin_server_decoration::EV_MODE).unwrap();
    assert_eq!(m.uints, vec![1]);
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

/// window_session's toplevel shown with its 4x3 buffer, a second buffer
/// (BUF2, at 48) ready, and wl_subcompositor bound as 30.
fn shown_session() -> Session {
    let mut s = window_session();
    s.req(POOL, wl_shm_pool::REQ_CREATE_BUFFER, &[Arg::NewId(BUF2), Arg::Int(48), Arg::Int(2), Arg::Int(2), Arg::Int(8), Arg::Uint(wl_shm::FORMAT_ARGB8888)], &[]);
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let g = s.global(wl_subcompositor::ID);
    s.bind(g, wl_subcompositor::ID, 1, 30);
    s.take();
    s
}

#[test]
fn subsurfaces_are_layers_on_their_window() {
    let mut s = shown_session();
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(31)], &[]);
    s.req(30, wl_subcompositor::REQ_GET_SUBSURFACE, &[Arg::NewId(32), Arg::Object(31), Arg::Object(SURF)], &[]);
    s.req(32, wl_subsurface::REQ_SET_POSITION, &[Arg::Int(2), Arg::Int(1)], &[]);
    s.req(31, wl_surface::REQ_ATTACH, &[Arg::Object(BUF2), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(31, wl_surface::REQ_COMMIT, &[], &[]);
    let (win, w, h, l) = s.host.shown.last().unwrap().clone();
    assert_eq!((win, w, h, l.len()), (100, 4, 3, 2));
    assert_eq!((l[1].x, l[1].y, l[1].view.offset, l[1].view.format), (2, 1, 48, wl_shm::FORMAT_ARGB8888));
    assert_eq!(s.host.windows.len(), 1, "no window of its own");

    // The pointer goes to it where it is, in its own coordinates...
    s.req(30, wl_subcompositor::REQ_DESTROY, &[], &[]);
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    let gs = s.global(wl_seat::ID);
    s.bind(gs, wl_seat::ID, 7, 40);
    s.req(40, wl_seat::REQ_GET_POINTER, &[Arg::NewId(41)], &[]);
    s.take();
    s.c.pointer_motion(100, 3, 2, 1);
    s.read();
    assert_eq!(s.has(wl_pointer::ID, wl_pointer::EV_ENTER).unwrap().uints[1..], [31, 256, 256]);
    s.take();
    s.c.pointer_motion(100, 0, 0, 2);
    s.read();
    assert_eq!(s.has(wl_pointer::ID, wl_pointer::EV_ENTER).unwrap().uints[1], SURF);
    // ... unless its input region is empty.
    s.req(COMP, wl_compositor::REQ_CREATE_REGION, &[Arg::NewId(42)], &[]);
    s.req(31, wl_surface::REQ_SET_INPUT_REGION, &[Arg::Object(42)], &[]);
    s.req(31, wl_surface::REQ_COMMIT, &[], &[]);
    s.take();
    s.c.pointer_motion(100, 3, 2, 3);
    s.read();
    assert!(s.has(wl_pointer::ID, wl_pointer::EV_ENTER).is_none(), "still on the window");

    // Gone: the window is drawn without it, and its buffer comes back.
    s.take();
    s.req(32, wl_subsurface::REQ_DESTROY, &[], &[]);
    assert_eq!(s.host.shown.last().unwrap().3.len(), 1);
    assert!(s.has(wl_buffer::ID, wl_buffer::EV_RELEASE).is_some());
}

#[test]
fn a_subsurface_may_not_be_its_own_ancestor() {
    let mut s = shown_session();
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(31)], &[]);
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(33)], &[]);
    s.req(30, wl_subcompositor::REQ_GET_SUBSURFACE, &[Arg::NewId(32), Arg::Object(31), Arg::Object(SURF)], &[]);
    s.req(30, wl_subcompositor::REQ_GET_SUBSURFACE, &[Arg::NewId(34), Arg::Object(33), Arg::Object(31)], &[]);
    assert!(!s.c.dead);
    s.req(30, wl_subcompositor::REQ_GET_SUBSURFACE, &[Arg::NewId(35), Arg::Object(SURF), Arg::Object(33)], &[]);
    assert!(s.c.dead, "a cycle");
}

/// A 2x2 menu below the window's point (1, 2), as GTK asks.
fn open_menu(s: &mut Session) -> u32 {
    s.req(WM, xdg_wm_base::REQ_CREATE_POSITIONER, &[Arg::NewId(50)], &[]);
    s.req(50, xdg_positioner::REQ_SET_SIZE, &[Arg::Int(2), Arg::Int(2)], &[]);
    s.req(50, xdg_positioner::REQ_SET_ANCHOR_RECT, &[Arg::Int(1), Arg::Int(1), Arg::Int(1), Arg::Int(1)], &[]);
    s.req(50, xdg_positioner::REQ_SET_ANCHOR, &[Arg::Uint(xdg_positioner::ANCHOR_BOTTOM_LEFT)], &[]);
    s.req(50, xdg_positioner::REQ_SET_GRAVITY, &[Arg::Uint(xdg_positioner::GRAVITY_BOTTOM_RIGHT)], &[]);
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(51)], &[]);
    s.req(WM, xdg_wm_base::REQ_GET_XDG_SURFACE, &[Arg::NewId(52), Arg::Object(51)], &[]);
    s.req(52, xdg_surface::REQ_GET_POPUP, &[Arg::NewId(53), Arg::Object(XDG), Arg::Object(50)], &[]);
    s.take();
    s.req(51, wl_surface::REQ_COMMIT, &[], &[]);
    let c = s.has(xdg_popup::ID, xdg_popup::EV_CONFIGURE).expect("placed").uints.clone();
    let serial = s.has(xdg_surface::ID, xdg_surface::EV_CONFIGURE).unwrap().uints[0];
    s.req(52, xdg_surface::REQ_ACK_CONFIGURE, &[Arg::Uint(serial)], &[]);
    s.req(51, wl_surface::REQ_ATTACH, &[Arg::Object(BUF2), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(51, wl_surface::REQ_COMMIT, &[], &[]);
    c[0]
}

#[test]
fn menus_open_where_their_positioner_says() {
    let mut s = shown_session();
    let x = open_menu(&mut s);
    assert_eq!(x, 1);
    let (_, _, _, l) = s.host.shown.last().unwrap().clone();
    assert_eq!(l.len(), 2);
    assert_eq!((l[1].x, l[1].y), (1, 1), "slid up to stay in the 4x3 window");
    assert!(!s.c.dead);

    // A press outside it closes it, and reaches nothing else.
    let gs = s.global(wl_seat::ID);
    s.bind(gs, wl_seat::ID, 7, 40);
    s.req(40, wl_seat::REQ_GET_POINTER, &[Arg::NewId(41)], &[]);
    s.take();
    s.c.pointer_button(100, 0, 0, 0x110, true, 1);
    s.read();
    assert!(s.has(xdg_popup::ID, xdg_popup::EV_POPUP_DONE).is_some());
    assert!(s.has(wl_pointer::ID, wl_pointer::EV_BUTTON).is_none());
    s.req(53, xdg_popup::REQ_DESTROY, &[], &[]);
    assert_eq!(s.host.shown.last().unwrap().3.len(), 1, "drawn without it");
}

#[test]
fn a_press_on_a_menu_goes_to_it() {
    let mut s = shown_session();
    open_menu(&mut s);
    let gs = s.global(wl_seat::ID);
    s.bind(gs, wl_seat::ID, 7, 40);
    s.req(40, wl_seat::REQ_GET_POINTER, &[Arg::NewId(41)], &[]);
    s.take();
    s.c.pointer_button(100, 2, 2, 0x110, true, 1);
    s.read();
    assert_eq!(s.has(wl_pointer::ID, wl_pointer::EV_ENTER).unwrap().uints[1..], [51, 256, 256]);
    assert!(s.has(wl_pointer::ID, wl_pointer::EV_BUTTON).is_some());
    assert!(s.has(xdg_popup::ID, xdg_popup::EV_POPUP_DONE).is_none());
}

#[test]
fn a_popup_needs_a_complete_positioner() {
    let mut s = shown_session();
    s.req(WM, xdg_wm_base::REQ_CREATE_POSITIONER, &[Arg::NewId(50)], &[]);
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(51)], &[]);
    s.req(WM, xdg_wm_base::REQ_GET_XDG_SURFACE, &[Arg::NewId(52), Arg::Object(51)], &[]);
    s.req(52, xdg_surface::REQ_GET_POPUP, &[Arg::NewId(53), Arg::Object(XDG), Arg::Object(50)], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], xdg_wm_base::ERROR_INVALID_POSITIONER);
    let mut s = shown_session();
    s.req(WM, xdg_wm_base::REQ_CREATE_POSITIONER, &[Arg::NewId(50)], &[]);
    s.req(50, xdg_positioner::REQ_SET_SIZE, &[Arg::Int(0), Arg::Int(2)], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], xdg_positioner::ERROR_INVALID_INPUT);
}

#[test]
fn window_geometry_cuts_the_shadows_off() {
    let mut s = window_session();
    s.req(XDG, xdg_surface::REQ_SET_WINDOW_GEOMETRY, &[Arg::Int(1), Arg::Int(1), Arg::Int(2), Arg::Int(2)], &[]);
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.host.windows[0].2..=s.host.windows[0].3, 2..=2);
    let (_, w, h, l) = s.host.shown[0].clone();
    assert_eq!((w, h, l[0].x, l[0].y), (2, 2, -1, -1));
    // The pointer on the window is on the surface one pixel further.
    let gs = s.global(wl_seat::ID);
    s.bind(gs, wl_seat::ID, 7, 40);
    s.req(40, wl_seat::REQ_GET_POINTER, &[Arg::NewId(41)], &[]);
    s.take();
    s.c.pointer_motion(100, 0, 0, 1);
    s.read();
    assert_eq!(s.has(wl_pointer::ID, wl_pointer::EV_ENTER).unwrap().uints[1..], [SURF, 256, 256]);
    // Nonsense geometry is a protocol error.
    s.req(XDG, xdg_surface::REQ_SET_WINDOW_GEOMETRY, &[Arg::Int(0), Arg::Int(0), Arg::Int(0), Arg::Int(2)], &[]);
    assert!(s.c.dead);
}

#[test]
fn a_new_window_is_offered_a_size_that_fits() {
    let mut s = Session::new();
    s.c.first_size = (900, 600);
    s.start();
    let (gc, gw) = (s.global(wl_compositor::ID), s.global(xdg_wm_base::ID));
    s.bind(gc, wl_compositor::ID, 4, COMP);
    s.bind(gw, xdg_wm_base::ID, 5, WM);
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(SURF)], &[]);
    s.req(WM, xdg_wm_base::REQ_GET_XDG_SURFACE, &[Arg::NewId(XDG), Arg::Object(SURF)], &[]);
    s.req(XDG, xdg_surface::REQ_GET_TOPLEVEL, &[Arg::NewId(TOP)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.has(xdg_toplevel::ID, xdg_toplevel::EV_CONFIGURE).unwrap().uints[..2], [900, 600]);
}

#[test]
fn a_window_made_again_is_not_told_it_fills_the_screen() {
    let mut s = window_session();
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let win = s.host.shown.last().unwrap().0;
    s.c.size(win, 1200, 700, true);
    s.read();
    s.take();
    // Unmapped, then committed again: a first size, and no more than active.
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(0), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.has(xdg_toplevel::ID, xdg_toplevel::EV_CONFIGURE).unwrap().arrays, [xdg_toplevel::STATE_ACTIVATED.to_le_bytes()]);
}

#[test]
fn a_viewport_shows_part_of_the_buffer() {
    let mut s = window_session();
    let g = s.global(wp_viewporter::ID);
    s.bind(g, wp_viewporter::ID, 1, 40);
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(41), Arg::Object(SURF)], &[]);
    // From (1, 1), 2x2 pixels (24.8 fixed point); only seen once committed.
    s.req(41, wp_viewport::REQ_SET_SOURCE, &[Arg::Int(256), Arg::Int(256), Arg::Int(512), Arg::Int(512)], &[]);
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let (_, w, h, l) = s.host.shown.last().unwrap().clone();
    assert_eq!((w, h, l[0].view.offset, l[0].view.w, l[0].view.h), (2, 2, 20, 2, 2));
    // A smaller destination shows the top left of the part; unset, all.
    s.req(41, wp_viewport::REQ_SET_DESTINATION, &[Arg::Int(1), Arg::Int(1)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let l = s.host.shown.last().unwrap().3.clone();
    assert_eq!((l[0].view.offset, l[0].view.w, l[0].view.h), (20, 1, 1));
    s.req(41, wp_viewport::REQ_SET_DESTINATION, &[Arg::Int(-1), Arg::Int(-1)], &[]);
    s.req(41, wp_viewport::REQ_SET_SOURCE, &[Arg::Int(-256), Arg::Int(-256), Arg::Int(-256), Arg::Int(-256)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let l = s.host.shown.last().unwrap().3.clone();
    assert_eq!((l[0].view.offset, l[0].view.w, l[0].view.h), (0, 4, 3));
    // A part past the buffer is cut to it.
    s.req(41, wp_viewport::REQ_SET_SOURCE, &[Arg::Int(768), Arg::Int(0), Arg::Int(2560), Arg::Int(2560)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    let l = s.host.shown.last().unwrap().3.clone();
    assert_eq!((l[0].view.offset, l[0].view.w, l[0].view.h), (12, 1, 3));
    // Destroyed: back to the whole buffer, and a new one may be made.
    s.req(41, wp_viewport::REQ_DESTROY, &[], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    assert_eq!(s.host.shown.last().unwrap().3[0].view.w, 4);
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(42), Arg::Object(SURF)], &[]);
    assert!(!s.c.dead);

    // Two for one surface, or nonsense values, are protocol errors.
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(43), Arg::Object(SURF)], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wp_viewporter::ERROR_VIEWPORT_EXISTS);
    let mut s = window_session();
    let g = s.global(wp_viewporter::ID);
    s.bind(g, wp_viewporter::ID, 1, 40);
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(41), Arg::Object(SURF)], &[]);
    s.req(41, wp_viewport::REQ_SET_SOURCE, &[Arg::Int(0), Arg::Int(0), Arg::Int(0), Arg::Int(256)], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wp_viewport::ERROR_BAD_VALUE);
    let mut s = window_session();
    let g = s.global(wp_viewporter::ID);
    s.bind(g, wp_viewporter::ID, 1, 40);
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(41), Arg::Object(SURF)], &[]);
    s.req(41, wp_viewport::REQ_SET_DESTINATION, &[Arg::Int(0), Arg::Int(5)], &[]);
    assert_eq!(s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1], wp_viewport::ERROR_BAD_VALUE);
}

#[test]
fn wines_client_area_is_a_subsurface_with_a_viewport() {
    // As Wine's Wayland driver: the window's buffer cut by a viewport, and
    // the client area (Vulkan's pictures) a subsurface above it.
    let mut s = window_session();
    let g = s.global(wp_viewporter::ID);
    s.bind(g, wp_viewporter::ID, 1, 40);
    let g = s.global(wl_subcompositor::ID);
    s.bind(g, wl_subcompositor::ID, 1, 41);
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(42), Arg::Object(SURF)], &[]);
    s.req(42, wp_viewport::REQ_SET_DESTINATION, &[Arg::Int(3), Arg::Int(3)], &[]);
    s.req(SURF, wl_surface::REQ_ATTACH, &[Arg::Object(BUF), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(42, wp_viewport::REQ_SET_SOURCE, &[Arg::Int(0), Arg::Int(0), Arg::Int(768), Arg::Int(768)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(43)], &[]);
    s.req(COMP, wl_compositor::REQ_CREATE_REGION, &[Arg::NewId(44)], &[]);
    s.req(43, wl_surface::REQ_SET_INPUT_REGION, &[Arg::Object(44)], &[]);
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(45), Arg::Object(43)], &[]);
    s.req(41, wl_subcompositor::REQ_GET_SUBSURFACE, &[Arg::NewId(46), Arg::Object(43), Arg::Object(SURF)], &[]);
    s.req(46, wl_subsurface::REQ_SET_DESYNC, &[], &[]);
    s.req(46, wl_subsurface::REQ_SET_POSITION, &[Arg::Int(1), Arg::Int(1)], &[]);
    s.req(46, wl_subsurface::REQ_PLACE_ABOVE, &[Arg::Object(SURF)], &[]);
    s.req(45, wp_viewport::REQ_SET_DESTINATION, &[Arg::Int(2), Arg::Int(2)], &[]);
    s.req(SURF, wl_surface::REQ_COMMIT, &[], &[]);
    // Its own pool and buffer, as Mesa's.
    s.req(SHM, wl_shm::REQ_CREATE_POOL, &[Arg::NewId(47), Arg::Fd(0), Arg::Int(4096)], &[FdRef::mem(4, 1)]);
    s.req(47, wl_shm_pool::REQ_CREATE_BUFFER, &[Arg::NewId(48), Arg::Int(0), Arg::Int(2), Arg::Int(2), Arg::Int(8), Arg::Uint(wl_shm::FORMAT_XRGB8888)], &[]);
    s.req(43, wl_surface::REQ_ATTACH, &[Arg::Object(48), Arg::Int(0), Arg::Int(0)], &[]);
    s.req(43, wl_surface::REQ_DAMAGE_BUFFER, &[Arg::Int(0), Arg::Int(0), Arg::Int(i32::MAX), Arg::Int(i32::MAX)], &[]);
    s.req(43, wl_surface::REQ_COMMIT, &[], &[]);
    assert!(!s.c.dead);
    let (_, w, h, l) = s.host.shown.last().unwrap().clone();
    assert_eq!((w, h, l.len()), (3, 3, 2), "{l:?}");
    assert_eq!((l[1].x, l[1].y, l[1].view.mem, l[1].view.w), (1, 1, FdRef::mem(4, 1), 2));
}

/// Damages `surface` (in buffer pixels) and commits it, with buffer `buf`
/// if not 0; what jinxed was asked to draw again.
fn damaged(s: &mut Session, surface: u32, buf: u32, rects: &[[i32; 4]]) -> Vec<Rect> {
    if buf != 0 {
        s.req(surface, wl_surface::REQ_ATTACH, &[Arg::Object(buf), Arg::Int(0), Arg::Int(0)], &[]);
    }
    for r in rects {
        s.req(surface, wl_surface::REQ_DAMAGE_BUFFER, &r.map(Arg::Int), &[]);
    }
    s.host.dirty.clear();
    s.req(surface, wl_surface::REQ_COMMIT, &[], &[]);
    assert!(!s.c.dead);
    std::mem::take(&mut s.host.dirty)
}

#[test]
fn only_the_damage_is_drawn_again() {
    let mut s = shown_session();
    let all = Rect::new(0, 0, 4, 3);
    assert_eq!(s.host.dirty, [all], "a new window");
    assert_eq!(damaged(&mut s, SURF, BUF, &[[1, 1, 2, 1]]), [Rect::new(1, 1, 2, 1)]);
    // Several: the rectangle around them. Nonsense ones do no harm.
    assert_eq!(damaged(&mut s, SURF, BUF, &[[0, 0, 1, 1], [2, 1, 1, 1], [1, 1, -5, 2]]), [Rect::new(0, 0, 3, 2)]);
    for r in [[i32::MIN, 0, i32::MAX, 3], [0, i32::MAX, 1, i32::MAX], [2, 2, i32::MIN, i32::MIN]] {
        assert_eq!(damaged(&mut s, SURF, 0, &[r]), []);
    }
    assert_eq!(damaged(&mut s, SURF, BUF, &[[-3, 2, i32::MAX, i32::MAX]]), [Rect::new(0, 2, 4, 1)]);
    // No damage: nothing with no new buffer, all with one.
    assert_eq!(damaged(&mut s, SURF, 0, &[]), []);
    assert_eq!(damaged(&mut s, SURF, BUF, &[]), [all]);
    // The damage of an earlier commit is not kept.
    assert_eq!(damaged(&mut s, SURF, BUF, &[[3, 0, 1, 1]]), [Rect::new(3, 0, 1, 1)]);
    // Another size: all of it.
    assert_eq!(damaged(&mut s, SURF, BUF2, &[[0, 0, 1, 1]]), [Rect::new(0, 0, 2, 2)]);
}

#[test]
fn damage_is_moved_to_where_the_surface_is() {
    let mut s = shown_session();
    s.req(COMP, wl_compositor::REQ_CREATE_SURFACE, &[Arg::NewId(31)], &[]);
    s.req(30, wl_subcompositor::REQ_GET_SUBSURFACE, &[Arg::NewId(32), Arg::Object(31), Arg::Object(SURF)], &[]);
    s.req(32, wl_subsurface::REQ_SET_POSITION, &[Arg::Int(2), Arg::Int(1)], &[]);
    let all = Rect::new(0, 0, 4, 3);
    assert_eq!(damaged(&mut s, 31, BUF2, &[[0, 0, 1, 1]]), [all], "a new layer");
    assert_eq!(damaged(&mut s, 31, BUF2, &[[1, 1, 9, 9]]), [Rect::new(3, 2, 1, 1)]);
    // Moved, cut, or gone: all of the window.
    s.req(32, wl_subsurface::REQ_SET_POSITION, &[Arg::Int(1), Arg::Int(0)], &[]);
    assert_eq!(damaged(&mut s, SURF, 0, &[]), [all]);
    let g = s.global(wp_viewporter::ID);
    s.bind(g, wp_viewporter::ID, 1, 40);
    s.req(40, wp_viewporter::REQ_GET_VIEWPORT, &[Arg::NewId(41), Arg::Object(31)], &[]);
    s.req(41, wp_viewport::REQ_SET_SOURCE, &[Arg::Int(256), Arg::Int(256), Arg::Int(256), Arg::Int(256)], &[]);
    assert_eq!(damaged(&mut s, 31, 0, &[]), [all]);
    // Buffer pixel (1, 1) is now the layer's first, at (1, 0).
    assert_eq!(damaged(&mut s, 31, BUF2, &[[0, 0, 1, 1]]), []);
    assert_eq!(damaged(&mut s, 31, BUF2, &[[1, 1, 1, 1]]), [Rect::new(1, 0, 1, 1)]);
    // wl_surface.damage is in the surface's coordinates: with a viewport,
    // all of the surface.
    s.req(31, wl_surface::REQ_DAMAGE, &[Arg::Int(0), Arg::Int(0), Arg::Int(1), Arg::Int(1)], &[]);
    assert_eq!(damaged(&mut s, 31, BUF2, &[]), [Rect::new(1, 0, 1, 1)]);
    s.host.dirty.clear();
    s.req(32, wl_subsurface::REQ_DESTROY, &[], &[]);
    assert_eq!(s.host.dirty, [all]);
}

#[test]
fn another_screen_size_reaches_the_outputs() {
    let mut s = Session::new();
    s.start();
    let name = s.globals.iter().find(|g| g.1 == b"wl_output").unwrap().0;
    s.bind(name, wl_output::ID, 2, 40);
    s.bind(name, wl_output::ID, 1, 41);
    s.events.clear();
    s.host.size = (1024, 768);
    s.c.new_screen(&s.host);
    s.read();
    let of = |op: u16| s.events.iter().filter(|e| e.iface == wl_output::ID && e.opcode == op).count();
    // Only the second version has "done".
    assert_eq!((of(wl_output::EV_GEOMETRY), of(wl_output::EV_MODE), of(wl_output::EV_DONE)), (2, 2, 1));
    let m = s.has(wl_output::ID, wl_output::EV_MODE).unwrap();
    assert_eq!(m.uints[1..3], [1024, 768]);
}

/// A client that found the GPU, its buffer's parameters as object 41.
fn gpu_session() -> Session {
    let mut s = Session::new();
    s.host.picture = FdRef::mem(5, 2);
    s.start();
    let g = s.global(zwp_linux_dmabuf_v1::ID);
    s.bind(g, zwp_linux_dmabuf_v1::ID, 4, 40);
    s.take();
    s.req(40, zwp_linux_dmabuf_v1::REQ_CREATE_PARAMS, &[Arg::NewId(41)], &[]);
    s
}

const PLANE: [Arg; 6] = [Arg::Fd(0), Arg::Uint(0), Arg::Uint(0), Arg::Uint(256), Arg::Uint(0xFF_FFFF), Arg::Uint(u32::MAX)];

#[test]
fn the_gpu_is_offered_only_when_there_is_one() {
    let mut s = Session::new();
    s.start();
    assert!(!s.globals.iter().any(|g| g.1 == b"zwp_linux_dmabuf_v1"));
    // Nor by who guesses its name.
    s.bind(GLOBALS.len() as u32, zwp_linux_dmabuf_v1::ID, 4, 40);
    assert!(s.c.dead);

    let mut s = gpu_session();
    s.req(40, zwp_linux_dmabuf_v1::REQ_GET_DEFAULT_FEEDBACK, &[Arg::NewId(42)], &[]);
    let f = zwp_linux_dmabuf_feedback_v1::ID;
    assert_eq!(s.fds, vec![FdRef::mem(8, 1)]);
    assert_eq!(s.has(f, zwp_linux_dmabuf_feedback_v1::EV_MAIN_DEVICE).unwrap().arrays, vec![vec![0x80, 0xE2, 0, 0, 0, 0, 0, 0]]);
    assert_eq!(s.has(f, zwp_linux_dmabuf_feedback_v1::EV_TRANCHE_FORMATS).unwrap().arrays, vec![vec![0, 0, 1, 0, 2, 0, 3, 0]]);
    assert_eq!(s.events.last().unwrap().opcode, zwp_linux_dmabuf_feedback_v1::EV_DONE);
}

#[test]
fn a_picture_of_the_gpu_is_a_buffer() {
    use zwp_linux_buffer_params_v1::*;
    let size = [Arg::Int(64), Arg::Int(48), Arg::Uint(u32::from_le_bytes(*b"XR24")), Arg::Uint(0)];
    let mut s = gpu_session();
    s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(5, 2)]);
    assert_eq!(s.c.held().collect::<Vec<_>>(), vec![FdRef::mem(5, 2)]);
    s.req(41, REQ_CREATE_IMMED, &[&[Arg::NewId(43)], &size[..]].concat(), &[]);
    s.req(41, REQ_DESTROY, &[], &[]);
    assert!(!s.c.dead && s.host.released.is_empty(), "the buffer has it");
    s.req(43, wl_buffer::REQ_DESTROY, &[], &[]);
    assert_eq!(s.host.released, vec![FdRef::mem(5, 2)]);

    // Asked for without a name: the client is told one, or that it failed.
    let mut s = gpu_session();
    s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(5, 2)]);
    s.req(41, REQ_CREATE, &size, &[]);
    assert_eq!(s.has(ID, EV_CREATED).unwrap().uints, vec![0xFF00_0000]);
    s.c.end(&mut s.host);
    assert_eq!(s.host.released.len(), 1);
    let mut s = gpu_session();
    s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(6, 2)]);
    s.req(41, REQ_CREATE, &size, &[]);
    assert!(s.has(ID, EV_FAILED).is_some() && !s.c.dead);
    s.c.end(&mut s.host);
    assert_eq!(s.host.released, vec![FdRef::mem(6, 2)]);
}

#[test]
fn bad_parameters_end_the_client() {
    use zwp_linux_buffer_params_v1::*;
    let make = |s: &mut Session, format: &[u8; 4], w: i32| {
        s.req(41, REQ_CREATE_IMMED, &[Arg::NewId(43), Arg::Int(w), Arg::Int(48), Arg::Uint(u32::from_le_bytes(*format)), Arg::Uint(0)], &[]);
    };
    let error = |s: &Session| s.has(wl_display::ID, wl_display::EV_ERROR).unwrap().uints[1];
    let mut s = gpu_session();
    make(&mut s, b"XR24", 64);
    assert_eq!(error(&s), ERROR_INCOMPLETE);
    for (format, w) in [(b"NV12", 64), (b"XR24", 65), (b"XR24", -1)] {
        let mut s = gpu_session();
        s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(5, 2)]);
        make(&mut s, format, w);
        assert_eq!(error(&s), ERROR_INVALID_WL_BUFFER);
    }
    // The second time, a second plane, one that is no memfd.
    let mut s = gpu_session();
    s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(5, 2)]);
    make(&mut s, b"AR24", 64);
    s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(5, 2)]);
    assert_eq!(error(&s), ERROR_ALREADY_USED);
    let mut s = gpu_session();
    s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(5, 2)]);
    s.req(41, REQ_ADD, &PLANE, &[FdRef::mem(5, 2)]);
    assert_eq!(error(&s), ERROR_PLANE_SET);
    let mut s = gpu_session();
    s.req(41, REQ_ADD, &PLANE, &[FdRef::NONE]);
    assert_eq!(error(&s), ERROR_INVALID_WL_BUFFER);
}
