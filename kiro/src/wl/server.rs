//! The Wayland compositor's side of one client: its objects, surfaces,
//! memory pools and windows, the requests it sends and the events it
//! gets. Everything the compositor needs from kiro (windows on the
//! desktop, memfds, the keymap) goes through `Host`, so this file is tested
//! on the host.
//!
//! What a client gets:
//! - wl_compositor, wl_surface, wl_region, wl_callback (frame callbacks);
//! - wl_shm with ARGB8888 and XRGB8888 pools in memfds;
//! - xdg_wm_base: toplevels become jiro windows (jiro draws the frame,
//!   so xdg-decoration answers "server side"); popups are refused for now
//!   (closed at once: `popup_done`);
//! - wl_seat with a pointer and a keyboard (an XKB keymap from kiro),
//!   wl_output (the screen), wl_subcompositor and wl_data_device_manager
//!   (accepted, their content not shown yet).
//!
//! The versions offered are the ones handled here (`GLOBALS`), never more
//! than the protocol files say: new protocol files only add messages of
//! higher versions, which no client is offered until this file handles
//! them.

use super::objects::{Object, Objects, MAX_CLIENT_IDS};
use super::proto::{self, *};
use super::wire::{self, Arg, Args, WireError, HEADER, MAX_MESSAGE};

pub const IN_MAX: usize = 2 * MAX_MESSAGE;
pub const OUT_MAX: usize = 16 << 10;
pub const MAX_SURFACES: usize = 32;
pub const MAX_POOLS: usize = 16;
pub const MAX_BUFFERS: usize = 64;
/// Files waiting in either direction.
pub const MAX_FDS: usize = 32;
/// Frame callbacks per surface.
const MAX_FRAMES: usize = 8;
const TITLE_MAX: usize = 64;
/// Seat objects of one kind (pointers, keyboards) per client.
const MAX_SEAT_OBJECTS: usize = 4;

/// A file a client sent or gets: what the compositor keeps of it. Only
/// memfds matter (pools, keymaps); others are dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FdRef {
    /// 0: none or not a memfd; 1: a memfd.
    pub kind: u8,
    pub id: u8,
    pub gen: u16,
}

impl FdRef {
    pub const NONE: FdRef = FdRef { kind: 0, id: 0, gen: 0 };

    pub fn mem(id: u8, gen: u16) -> FdRef {
        FdRef { kind: 1, id, gen }
    }

    pub fn is_mem(&self) -> bool {
        self.kind == 1
    }
}

/// Where a buffer's pixels are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub mem: FdRef,
    pub offset: u64,
    pub w: i32,
    pub h: i32,
    pub stride: i32,
    pub format: u32,
}

/// What the compositor asks of kiro.
pub trait Host {
    /// A new window `w` x `h` (content) titled `title`; its id, 0 if none.
    fn open(&mut self, title: &[u8], w: i32, h: i32) -> u32;
    fn close(&mut self, win: u32);
    fn retitle(&mut self, win: u32, title: &[u8]);
    /// Copies the buffer into the window (made that size). False if it
    /// can't be read.
    fn show(&mut self, win: u32, view: &View) -> bool;
    /// kiro keeps the memfd for a pool; false if `f` is not one.
    fn keep(&mut self, f: FdRef) -> bool;
    fn release(&mut self, f: FdRef);
    /// A new memfd holding the XKB keymap, and its size.
    fn keymap(&mut self) -> Option<(FdRef, u32)>;
    /// The screen, in pixels.
    fn screen(&self) -> (i32, i32);
}

/// The globals: name (index + 1), interface, the version handled here.
pub const GLOBALS: [(u16, u32); 8] = [
    (wl_compositor::ID, 5),
    (wl_subcompositor::ID, 1),
    (wl_shm::ID, 1),
    (wl_seat::ID, 7),
    (wl_output::ID, 4),
    (wl_data_device_manager::ID, 3),
    (xdg_wm_base::ID, 5),
    (zxdg_decoration_manager_v1::ID, 1),
];

fn offered(i: usize) -> u32 {
    let (iface, v) = GLOBALS[i];
    v.min(proto::INTERFACES[iface as usize].version)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Role {
    #[default]
    None,
    Toplevel,
    Popup,
    Subsurface,
}

#[derive(Clone, Copy)]
struct Surface {
    /// Its wl_surface id (0: free slot).
    id: u32,
    /// The buffer attached since the last commit (`attached` tells it
    /// changed; 0 then means none).
    pending: u32,
    attached: bool,
    xdg: u32,
    role_obj: u32,
    role: Role,
    /// A configure was sent; `acked` once the client answered.
    configured: bool,
    acked: bool,
    window: u32,
    title: [u8; TITLE_MAX],
    title_len: usize,
    frames: [u32; MAX_FRAMES],
    nframes: usize,
    /// Frame callbacks committed, answered at the next `tick`.
    due: [u32; MAX_FRAMES],
    ndue: usize,
}

impl Default for Surface {
    fn default() -> Surface {
        Surface {
            id: 0,
            pending: 0,
            attached: false,
            xdg: 0,
            role_obj: 0,
            role: Role::None,
            configured: false,
            acked: false,
            window: 0,
            title: [0; TITLE_MAX],
            title_len: 0,
            frames: [0; MAX_FRAMES],
            nframes: 0,
            due: [0; MAX_FRAMES],
            ndue: 0,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Pool {
    /// Its wl_shm_pool id while the client has it (0: destroyed).
    id: u32,
    used: bool,
    mem: FdRef,
    size: i32,
    /// Buffers made from it: the memory stays while they live.
    buffers: u16,
}

#[derive(Clone, Copy, Default)]
struct Buffer {
    id: u32,
    pool: u16,
    offset: i32,
    w: i32,
    h: i32,
    stride: i32,
    format: u32,
}

/// One client of the compositor. All-zero memory followed by `reset` is a
/// fresh client: kiro puts it in frames of its own.
pub struct Client {
    pub objects: Objects,
    surfaces: [Surface; MAX_SURFACES],
    pools: [Pool; MAX_POOLS],
    buffers: [Buffer; MAX_BUFFERS],
    inb: [u8; IN_MAX],
    inlen: usize,
    infds: [FdRef; MAX_FDS],
    ninfd: usize,
    out: [u8; OUT_MAX],
    outlen: usize,
    /// Files to send, and the byte of `out` they go with.
    outfds: [(FdRef, usize); MAX_FDS],
    noutfd: usize,
    pointers: [u32; MAX_SEAT_OBJECTS],
    keyboards: [u32; MAX_SEAT_OBJECTS],
    serial: u32,
    /// The pointer is over this surface (its id).
    pointer_on: u32,
    keys_on: u32,
    /// A protocol error was sent: the connection ends once it is out.
    pub dead: bool,
}

fn msg_of(o: Object, opcode: u16) -> Option<&'static Message> {
    proto::INTERFACES.get(o.iface as usize)?.requests.get(opcode as usize)
}

fn titled(s: &mut Surface, t: &[u8]) {
    let mut n = t.len().min(TITLE_MAX);
    while n > 0 && n < t.len() && (t[n] & 0xC0) == 0x80 {
        n -= 1; // not in the middle of a character
    }
    s.title[..n].copy_from_slice(&t[..n]);
    s.title_len = n;
}

impl Client {
    /// Starts over: only wl_display (id 1) exists.
    pub fn reset(&mut self) {
        self.objects.reset();
        // In place (no copies on kiro's small stacks).
        self.surfaces.fill(Surface::default());
        self.pools.fill(Pool::default());
        self.buffers.fill(Buffer::default());
        self.inlen = 0;
        self.infds.fill(FdRef::NONE);
        self.ninfd = 0;
        self.outlen = 0;
        self.outfds.fill((FdRef::NONE, 0));
        self.noutfd = 0;
        self.pointers.fill(0);
        self.keyboards.fill(0);
        self.serial = 0;
        self.pointer_on = 0;
        self.keys_on = 0;
        self.dead = false;
    }

    fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    /// Queues an event. A client that reads nothing while its events pile
    /// up is ended.
    fn send(&mut self, object: u32, opcode: u16, args: &[Arg]) {
        if self.dead {
            return;
        }
        match wire::encode(&mut self.out[self.outlen..], object, opcode, args) {
            Some(n) => self.outlen += n,
            None => self.dead = true,
        }
    }

    fn send_fd(&mut self, object: u32, opcode: u16, args: &[Arg], fd: FdRef) {
        if self.noutfd == MAX_FDS {
            self.dead = true;
            return;
        }
        let at = self.outlen;
        self.send(object, opcode, args);
        if !self.dead {
            self.outfds[self.noutfd] = (fd, at);
            self.noutfd += 1;
        }
    }

    /// A protocol error: told to the client, which is then cut off.
    fn error(&mut self, object: u32, code: u32, what: &[u8]) {
        self.send(1, wl_display::EV_ERROR, &[Arg::Object(object), Arg::Uint(code), Arg::Str(Some(what))]);
        self.dead = true;
    }

    /// The bytes waiting to go to the client, and the files that go with
    /// its first byte (if any): send them, then call `sent`.
    pub fn pending(&self) -> (&[u8], &[(FdRef, usize)]) {
        let first = self.outfds[..self.noutfd].iter().take_while(|f| f.1 == 0).count();
        // Bytes up to the next file's message.
        let end = self.outfds[first..self.noutfd].first().map_or(self.outlen, |f| f.1);
        (&self.out[..end], &self.outfds[..first])
    }

    /// `n` bytes and `nfds` files of `pending` went out.
    pub fn sent(&mut self, n: usize, nfds: usize) {
        self.out.copy_within(n..self.outlen, 0);
        self.outlen -= n;
        self.outfds.copy_within(nfds..self.noutfd, 0);
        self.noutfd -= nfds;
        for f in &mut self.outfds[..self.noutfd] {
            f.1 -= n;
        }
    }

    /// Files a client sent that the compositor still holds (not yet taken
    /// by a request), and the memfds of its pools.
    pub fn held(&self) -> impl Iterator<Item = FdRef> + '_ {
        let pools = self.pools.iter().filter(|p| p.used).map(|p| p.mem);
        let queued = self.infds[..self.ninfd].iter().copied();
        let going = self.outfds[..self.noutfd].iter().map(|f| f.0);
        pools.chain(queued).chain(going).filter(|f| f.is_mem())
    }

    /// Bytes and files from the client. Returns how many bytes it took
    /// (all of them unless its buffer is full); handles every whole
    /// message.
    pub fn receive(&mut self, host: &mut impl Host, data: &[u8], fds: &[FdRef]) -> usize {
        if self.dead {
            return data.len();
        }
        for f in fds {
            if self.ninfd == MAX_FDS {
                self.error(1, wl_display::ERROR_IMPLEMENTATION, b"too many files");
                return data.len();
            }
            self.infds[self.ninfd] = *f;
            self.ninfd += 1;
        }
        let n = data.len().min(IN_MAX - self.inlen);
        self.inb[self.inlen..self.inlen + n].copy_from_slice(&data[..n]);
        self.inlen += n;
        let mut at = 0;
        while !self.dead {
            let Some(h) = wire::header(&self.inb[at..self.inlen]) else { break };
            if h.size < HEADER || h.size % 4 != 0 || h.size > MAX_MESSAGE {
                self.error(1, wl_display::ERROR_INVALID_METHOD, b"bad message size");
                break;
            }
            if at + h.size > self.inlen {
                break;
            }
            let mut msg = [0u8; MAX_MESSAGE];
            msg[..h.size].copy_from_slice(&self.inb[at..at + h.size]);
            at += h.size;
            self.request(host, h.object, h.opcode, &msg[HEADER..h.size]);
        }
        self.inb.copy_within(at..self.inlen, 0);
        self.inlen -= at;
        n
    }

    /// Takes the next file the client sent.
    fn take_fd(&mut self) -> FdRef {
        if self.ninfd == 0 {
            return FdRef::NONE;
        }
        let f = self.infds[0];
        self.infds.copy_within(1..self.ninfd, 0);
        self.ninfd -= 1;
        f
    }

    fn request(&mut self, host: &mut impl Host, object: u32, opcode: u16, body: &[u8]) {
        let Some(o) = self.objects.get(object) else {
            self.error(1, wl_display::ERROR_INVALID_OBJECT, b"no such object");
            return;
        };
        let Some(m) = msg_of(o, opcode) else {
            self.error(object, wl_display::ERROR_INVALID_METHOD, b"no such request");
            return;
        };
        if m.since > o.version {
            self.error(object, wl_display::ERROR_INVALID_METHOD, b"request of a later version");
            return;
        }
        let args = match wire::decode(body, m.args, self.ninfd) {
            Ok(a) => a,
            Err(WireError::NoFd) => {
                self.error(object, wl_display::ERROR_INVALID_METHOD, b"missing file");
                return;
            }
            Err(WireError::Bad) => {
                self.error(object, wl_display::ERROR_INVALID_METHOD, b"bad arguments");
                return;
            }
        };
        let mut fds = [FdRef::NONE; 4];
        for f in fds.iter_mut().take(args.fds) {
            *f = self.take_fd();
        }
        if args.fds > fds.len() {
            for _ in fds.len()..args.fds {
                self.take_fd();
            }
        }
        // New objects of a known interface get the version of their parent.
        for (k, t) in m.args.iter().enumerate() {
            if let (Ty::NewId { iface: Some(i) }, Some(id)) = (t, args.new_id(k)) {
                if !self.create(id, *i, o.version) {
                    return;
                }
            }
        }
        self.handle(host, object, o, opcode, &args, &fds);
        if m.destructor && self.objects.get(object).is_some() {
            self.destroyed(object);
        }
    }

    /// Makes client object `id`; false (and an error) if it can't be.
    fn create(&mut self, id: u32, iface: u16, version: u32) -> bool {
        if (id as usize) >= MAX_CLIENT_IDS {
            self.error(1, wl_display::ERROR_NO_MEMORY, b"too many objects");
            return false;
        }
        if self.objects.insert(id, Object { iface, version, data: 0 }).is_err() {
            self.error(1, wl_display::ERROR_INVALID_OBJECT, b"id in use");
            return false;
        }
        true
    }

    /// Object `id` is gone: the client may use its id again.
    fn destroyed(&mut self, id: u32) {
        self.objects.remove(id);
        if id < super::objects::SERVER_BASE {
            self.send(1, wl_display::EV_DELETE_ID, &[Arg::Uint(id)]);
        }
    }

    fn surface_index(&self, id: u32) -> Option<usize> {
        if id == 0 {
            return None;
        }
        self.surfaces.iter().position(|s| s.id == id)
    }

    fn handle(&mut self, host: &mut impl Host, object: u32, o: Object, opcode: u16, a: &Args, fds: &[FdRef; 4]) {
        let iface = o.iface;
        match (iface, opcode) {
            (wl_display::ID, wl_display::REQ_SYNC) => {
                let cb = a.new_id(0).unwrap_or(0);
                let s = self.next_serial();
                self.send(cb, wl_callback::EV_DONE, &[Arg::Uint(s)]);
                self.destroyed(cb);
            }
            (wl_display::ID, wl_display::REQ_GET_REGISTRY) => {
                let reg = a.new_id(0).unwrap_or(0);
                for (i, (g, _)) in GLOBALS.iter().enumerate() {
                    let name = proto::INTERFACES[*g as usize].name.as_bytes();
                    self.send(reg, wl_registry::EV_GLOBAL, &[Arg::Uint(i as u32 + 1), Arg::Str(Some(name)), Arg::Uint(offered(i))]);
                }
            }
            (wl_registry::ID, wl_registry::REQ_BIND) => self.bind(host, a),
            (wl_compositor::ID, wl_compositor::REQ_CREATE_SURFACE) => {
                let id = a.new_id(0).unwrap_or(0);
                match self.surfaces.iter().position(|s| s.id == 0) {
                    Some(i) => self.surfaces[i] = Surface { id, ..Surface::default() },
                    None => self.error(1, wl_display::ERROR_NO_MEMORY, b"too many surfaces"),
                }
            }
            (wl_surface::ID, _) => self.surface_request(host, object, opcode, a),
            (wl_shm::ID, wl_shm::REQ_CREATE_POOL) => {
                let (id, size) = (a.new_id(0).unwrap_or(0), a.int(2).unwrap_or(0));
                let mem = fds[0];
                if size <= 0 {
                    self.error(object, wl_shm::ERROR_INVALID_STRIDE, b"pool size");
                    return;
                }
                let Some(slot) = self.pools.iter().position(|p| !p.used) else {
                    self.error(1, wl_display::ERROR_NO_MEMORY, b"too many pools");
                    return;
                };
                if !host.keep(mem) {
                    self.error(object, wl_shm::ERROR_INVALID_FD, b"not shared memory");
                    return;
                }
                self.pools[slot] = Pool { id, used: true, mem, size, buffers: 0 };
                self.objects.set_data(id, slot as u32);
            }
            (wl_shm_pool::ID, wl_shm_pool::REQ_CREATE_BUFFER) => self.create_buffer(object, o, a),
            (wl_shm_pool::ID, wl_shm_pool::REQ_RESIZE) => {
                let p = &mut self.pools[o.data as usize];
                match a.int(0) {
                    Some(s) if s >= p.size => p.size = s,
                    _ => self.error(object, wl_shm::ERROR_INVALID_STRIDE, b"a pool can only grow"),
                }
            }
            (wl_shm_pool::ID, wl_shm_pool::REQ_DESTROY) => {
                self.pools[o.data as usize].id = 0;
                self.drop_pool(host, o.data as usize);
            }
            (wl_buffer::ID, wl_buffer::REQ_DESTROY) => {
                let b = self.buffers[o.data as usize];
                self.buffers[o.data as usize] = Buffer::default();
                let p = b.pool as usize;
                self.pools[p].buffers = self.pools[p].buffers.saturating_sub(1);
                self.drop_pool(host, p);
            }
            (wl_seat::ID, wl_seat::REQ_GET_POINTER) => {
                let id = a.new_id(0).unwrap_or(0);
                if let Some(slot) = self.pointers.iter_mut().find(|p| **p == 0) {
                    *slot = id;
                }
            }
            (wl_seat::ID, wl_seat::REQ_GET_KEYBOARD) => {
                let id = a.new_id(0).unwrap_or(0);
                if let Some(slot) = self.keyboards.iter_mut().find(|p| **p == 0) {
                    *slot = id;
                }
                if let Some((fd, size)) = host.keymap() {
                    self.send_fd(id, wl_keyboard::EV_KEYMAP, &[Arg::Uint(wl_keyboard::KEYMAP_FORMAT_XKB_V1), Arg::Fd(0), Arg::Uint(size)], fd);
                }
                if o.version >= 4 {
                    self.send(id, wl_keyboard::EV_REPEAT_INFO, &[Arg::Int(25), Arg::Int(600)]);
                }
            }
            (wl_pointer::ID, wl_pointer::REQ_RELEASE) => self.pointers.iter_mut().filter(|p| **p == object).for_each(|p| *p = 0),
            (wl_keyboard::ID, wl_keyboard::REQ_RELEASE) => self.keyboards.iter_mut().filter(|p| **p == object).for_each(|p| *p = 0),
            (wl_subcompositor::ID, wl_subcompositor::REQ_GET_SUBSURFACE) => {
                let Some(i) = a.object(1).and_then(|s| self.surface_index(s)) else {
                    self.error(object, wl_display::ERROR_INVALID_OBJECT, b"not a surface");
                    return;
                };
                if self.surfaces[i].role != Role::None || self.surfaces[i].xdg != 0 {
                    self.error(object, wl_subcompositor::ERROR_BAD_SURFACE, b"surface has a role");
                    return;
                }
                self.surfaces[i].role = Role::Subsurface;
            }
            (xdg_wm_base::ID, xdg_wm_base::REQ_GET_XDG_SURFACE) => {
                let (id, s) = (a.new_id(0).unwrap_or(0), a.object(1).unwrap_or(0));
                let Some(i) = self.surface_index(s) else {
                    // Its new object would point at another surface.
                    self.error(object, wl_display::ERROR_INVALID_OBJECT, b"not a surface");
                    return;
                };
                if self.surfaces[i].xdg != 0 || self.surfaces[i].role == Role::Subsurface {
                    self.error(object, xdg_wm_base::ERROR_ROLE, b"surface has a role");
                    return;
                }
                self.surfaces[i].xdg = id;
                self.objects.set_data(id, i as u32);
            }
            (xdg_surface::ID, _) => self.xdg_surface_request(host, object, o, opcode, a),
            (xdg_toplevel::ID, xdg_toplevel::REQ_SET_TITLE) => {
                let i = o.data as usize;
                if let Some(Some(t)) = a.str(0) {
                    titled(&mut self.surfaces[i], t);
                    let s = self.surfaces[i];
                    if s.window != 0 {
                        host.retitle(s.window, &s.title[..s.title_len]);
                    }
                }
            }
            (xdg_toplevel::ID, xdg_toplevel::REQ_DESTROY) | (xdg_popup::ID, xdg_popup::REQ_DESTROY) => {
                let s = &mut self.surfaces[o.data as usize];
                if s.role_obj == object {
                    let win = s.window;
                    s.role_obj = 0;
                    s.window = 0;
                    s.configured = false;
                    s.acked = false;
                    if win != 0 {
                        host.close(win);
                    }
                }
            }
            (zxdg_decoration_manager_v1::ID, zxdg_decoration_manager_v1::REQ_GET_TOPLEVEL_DECORATION) => {
                let id = a.new_id(0).unwrap_or(0);
                self.send(id, zxdg_toplevel_decoration_v1::EV_CONFIGURE, &[Arg::Uint(zxdg_toplevel_decoration_v1::MODE_SERVER_SIDE)]);
            }
            (zxdg_toplevel_decoration_v1::ID, zxdg_toplevel_decoration_v1::REQ_SET_MODE | zxdg_toplevel_decoration_v1::REQ_UNSET_MODE) => {
                self.send(object, zxdg_toplevel_decoration_v1::EV_CONFIGURE, &[Arg::Uint(zxdg_toplevel_decoration_v1::MODE_SERVER_SIDE)]);
            }
            // Everything else is accepted and has nothing to show yet:
            // regions, positioners, subsurface places, cursors, the data
            // device, window states, pongs, destructors.
            _ => {}
        }
    }

    fn bind(&mut self, host: &mut impl Host, a: &Args) {
        let (name, iface, version, id) = (a.uint(0).unwrap_or(0), a.str(1).flatten().unwrap_or(b""), a.uint(2).unwrap_or(0), a.new_id(3).unwrap_or(0));
        let Some(g) = (name as usize).checked_sub(1).filter(|g| *g < GLOBALS.len()) else {
            self.error(1, wl_display::ERROR_INVALID_OBJECT, b"no such global");
            return;
        };
        let i = GLOBALS[g].0;
        if proto::INTERFACES[i as usize].name.as_bytes() != iface {
            self.error(1, wl_display::ERROR_INVALID_OBJECT, b"wrong interface for this global");
            return;
        }
        if version == 0 || version > offered(g) {
            self.error(1, wl_display::ERROR_INVALID_OBJECT, b"version not offered");
            return;
        }
        if !self.create(id, i, version) {
            return;
        }
        match i {
            wl_shm::ID => {
                self.send(id, wl_shm::EV_FORMAT, &[Arg::Uint(wl_shm::FORMAT_ARGB8888)]);
                self.send(id, wl_shm::EV_FORMAT, &[Arg::Uint(wl_shm::FORMAT_XRGB8888)]);
            }
            wl_seat::ID => {
                let caps = wl_seat::CAPABILITY_POINTER | wl_seat::CAPABILITY_KEYBOARD;
                self.send(id, wl_seat::EV_CAPABILITIES, &[Arg::Uint(caps)]);
                if version >= 2 {
                    self.send(id, wl_seat::EV_NAME, &[Arg::Str(Some(b"seat0"))]);
                }
            }
            wl_output::ID => {
                let (w, h) = host.screen();
                // About 96 dots per inch.
                let (mw, mh) = (w * 254 / 960, h * 254 / 960);
                self.send(id, wl_output::EV_GEOMETRY, &[
                    Arg::Int(0), Arg::Int(0), Arg::Int(mw), Arg::Int(mh),
                    Arg::Int(wl_output::SUBPIXEL_UNKNOWN as i32), Arg::Str(Some(b"jiro")), Arg::Str(Some(b"screen")),
                    Arg::Int(wl_output::TRANSFORM_NORMAL as i32),
                ]);
                let flags = wl_output::MODE_CURRENT | wl_output::MODE_PREFERRED;
                self.send(id, wl_output::EV_MODE, &[Arg::Uint(flags), Arg::Int(w), Arg::Int(h), Arg::Int(60_000)]);
                if version >= 2 {
                    self.send(id, wl_output::EV_SCALE, &[Arg::Int(1)]);
                }
                if version >= 4 {
                    self.send(id, wl_output::EV_NAME, &[Arg::Str(Some(b"screen-1"))]);
                    self.send(id, wl_output::EV_DESCRIPTION, &[Arg::Str(Some(b"jiro's screen"))]);
                }
                if version >= 2 {
                    self.send(id, wl_output::EV_DONE, &[]);
                }
            }
            _ => {}
        }
    }

    fn surface_request(&mut self, host: &mut impl Host, object: u32, opcode: u16, a: &Args) {
        let Some(i) = self.surface_index(object) else { return };
        match opcode {
            wl_surface::REQ_ATTACH => {
                let b = a.object(0).unwrap_or(0);
                if b != 0 && self.objects.get(b).map(|o| o.iface) != Some(wl_buffer::ID) {
                    self.error(object, wl_display::ERROR_INVALID_OBJECT, b"not a buffer");
                    return;
                }
                self.surfaces[i].pending = b;
                self.surfaces[i].attached = true;
            }
            wl_surface::REQ_FRAME => {
                let cb = a.new_id(0).unwrap_or(0);
                let s = &mut self.surfaces[i];
                if s.nframes < MAX_FRAMES {
                    s.frames[s.nframes] = cb;
                    s.nframes += 1;
                } else {
                    // Too many at once: answered now.
                    self.send(cb, wl_callback::EV_DONE, &[Arg::Uint(0)]);
                    self.destroyed(cb);
                }
            }
            wl_surface::REQ_COMMIT => self.commit(host, i),
            wl_surface::REQ_DESTROY => {
                let s = self.surfaces[i];
                if s.xdg != 0 || s.role_obj != 0 {
                    // Their requests would find another surface here.
                    self.error(object, wl_surface::ERROR_DEFUNCT_ROLE_OBJECT, b"surface destroyed before its role");
                    return;
                }
                if s.window != 0 {
                    host.close(s.window);
                }
                for cb in s.frames[..s.nframes].iter().chain(s.due[..s.ndue].iter()) {
                    self.objects.remove(*cb);
                }
                if self.pointer_on == s.id {
                    self.pointer_on = 0;
                }
                if self.keys_on == s.id {
                    self.keys_on = 0;
                }
                self.surfaces[i] = Surface::default();
            }
            _ => {}
        }
    }

    fn create_buffer(&mut self, object: u32, o: Object, a: &Args) {
        let p = self.pools[o.data as usize];
        let id = a.new_id(0).unwrap_or(0);
        let (offset, w, h, stride, format) = (a.int(1).unwrap_or(-1), a.int(2).unwrap_or(0), a.int(3).unwrap_or(0), a.int(4).unwrap_or(0), a.uint(5).unwrap_or(u32::MAX));
        if format != wl_shm::FORMAT_ARGB8888 && format != wl_shm::FORMAT_XRGB8888 {
            self.error(object, wl_shm::ERROR_INVALID_FORMAT, b"format not offered");
            return;
        }
        let fits = offset >= 0
            && w > 0
            && h > 0
            && w <= 8192
            && h <= 8192
            && stride >= w * 4
            && (offset as i64 + stride as i64 * h as i64) <= p.size as i64;
        if !fits {
            self.error(object, wl_shm::ERROR_INVALID_STRIDE, b"buffer outside its pool");
            return;
        }
        let Some(slot) = self.buffers.iter().position(|b| b.id == 0) else {
            self.error(1, wl_display::ERROR_NO_MEMORY, b"too many buffers");
            return;
        };
        self.buffers[slot] = Buffer { id, pool: o.data as u16, offset, w, h, stride, format };
        self.pools[o.data as usize].buffers += 1;
        self.objects.set_data(id, slot as u32);
    }

    /// Gives back a pool's memfd once the client destroyed it and its
    /// buffers.
    fn drop_pool(&mut self, host: &mut impl Host, p: usize) {
        let pool = self.pools[p];
        if pool.used && pool.id == 0 && pool.buffers == 0 {
            host.release(pool.mem);
            self.pools[p] = Pool::default();
        }
    }

    fn view(&self, buffer: u32) -> Option<View> {
        let o = self.objects.get(buffer)?;
        let b = self.buffers.get(o.data as usize).filter(|b| b.id == buffer)?;
        let p = self.pools[b.pool as usize];
        Some(View { mem: p.mem, offset: b.offset as u64, w: b.w, h: b.h, stride: b.stride, format: b.format })
    }

    fn configure(&mut self, i: usize) {
        let s = self.surfaces[i];
        let serial = self.next_serial();
        if s.role == Role::Toplevel {
            if self.objects.get(s.role_obj).is_some_and(|o| o.version >= 5) {
                self.send(s.role_obj, xdg_toplevel::EV_WM_CAPABILITIES, &[Arg::Array(&[])]);
            }
            let states = xdg_toplevel::STATE_ACTIVATED.to_le_bytes();
            self.send(s.role_obj, xdg_toplevel::EV_CONFIGURE, &[Arg::Int(0), Arg::Int(0), Arg::Array(&states)]);
        }
        self.send(s.xdg, xdg_surface::EV_CONFIGURE, &[Arg::Uint(serial)]);
        self.surfaces[i].configured = true;
    }

    fn commit(&mut self, host: &mut impl Host, i: usize) {
        let s = self.surfaces[i];
        // Frame callbacks: answered at the next tick.
        let s2 = &mut self.surfaces[i];
        for k in 0..s.nframes {
            if s2.ndue < MAX_FRAMES {
                s2.due[s2.ndue] = s.frames[k];
                s2.ndue += 1;
            }
        }
        s2.nframes = 0;
        s2.attached = false;
        if s.role != Role::Toplevel || s.role_obj == 0 {
            // Not shown (yet): buffers come back at once.
            if s.attached && s.pending != 0 {
                self.send(s.pending, wl_buffer::EV_RELEASE, &[]);
            }
            return;
        }
        if !s.configured {
            if s.attached && s.pending != 0 {
                self.error(s.xdg, xdg_surface::ERROR_UNCONFIGURED_BUFFER, b"buffer before the first configure");
                return;
            }
            self.configure(i);
            return;
        }
        if !s.attached || !s.acked {
            return;
        }
        if s.pending == 0 {
            // Unmapped: the window goes until a new first commit.
            if s.window != 0 {
                host.close(s.window);
            }
            let t = &mut self.surfaces[i];
            t.window = 0;
            t.configured = false;
            t.acked = false;
            return;
        }
        let Some(v) = self.view(s.pending) else { return };
        let mut win = s.window;
        if win == 0 {
            win = host.open(&s.title[..s.title_len], v.w, v.h);
            self.surfaces[i].window = win;
        }
        if win != 0 {
            host.show(win, &v);
        }
        self.send(s.pending, wl_buffer::EV_RELEASE, &[]);
    }

    fn xdg_surface_request(&mut self, host: &mut impl Host, object: u32, o: Object, opcode: u16, a: &Args) {
        let i = o.data as usize;
        match opcode {
            xdg_surface::REQ_GET_TOPLEVEL | xdg_surface::REQ_GET_POPUP => {
                let id = a.new_id(0).unwrap_or(0);
                if self.surfaces[i].role_obj != 0 || matches!(self.surfaces[i].role, Role::Subsurface) {
                    self.error(object, xdg_wm_base::ERROR_ROLE, b"surface has a role");
                    return;
                }
                self.objects.set_data(id, i as u32);
                let s = &mut self.surfaces[i];
                s.role_obj = id;
                if opcode == xdg_surface::REQ_GET_TOPLEVEL {
                    s.role = Role::Toplevel;
                } else {
                    // Popups are not shown yet: told to go away at once.
                    s.role = Role::Popup;
                    self.send(id, xdg_popup::EV_CONFIGURE, &[Arg::Int(0), Arg::Int(0), Arg::Int(1), Arg::Int(1)]);
                    self.send(id, xdg_popup::EV_POPUP_DONE, &[]);
                }
            }
            xdg_surface::REQ_ACK_CONFIGURE => {
                if self.surfaces[i].configured {
                    self.surfaces[i].acked = true;
                }
            }
            xdg_surface::REQ_DESTROY => {
                if self.surfaces[i].role_obj != 0 && self.objects.get(self.surfaces[i].role_obj).is_some() {
                    self.error(object, xdg_surface::ERROR_DEFUNCT_ROLE_OBJECT, b"role object still there");
                    return;
                }
                self.surfaces[i].xdg = 0;
                self.surfaces[i].role = Role::None;
            }
            _ => {
                let _ = host;
            }
        }
    }

    /// Answers the frame callbacks committed since the last tick (`time`
    /// in ms): the client may draw its next frame.
    pub fn tick(&mut self, time: u32) {
        for i in 0..MAX_SURFACES {
            let s = self.surfaces[i];
            if s.id == 0 {
                continue;
            }
            for cb in &s.due[..s.ndue] {
                self.send(*cb, wl_callback::EV_DONE, &[Arg::Uint(time)]);
                self.destroyed(*cb);
            }
            self.surfaces[i].ndue = 0;
        }
    }

    /// The surface shown in window `win`.
    fn of_window(&self, win: u32) -> Option<u32> {
        if win == 0 {
            return None;
        }
        self.surfaces.iter().find(|s| s.window == win).map(|s| s.id)
    }

    /// Frame callbacks wait for the next `tick`.
    pub fn waiting(&self) -> bool {
        self.surfaces.iter().any(|s| s.ndue > 0)
    }

    pub fn has_window(&self, win: u32) -> bool {
        self.of_window(win).is_some()
    }

    /// The windows of this client.
    pub fn windows(&self) -> impl Iterator<Item = u32> + '_ {
        self.surfaces.iter().filter(|s| s.window != 0).map(|s| s.window)
    }

    /// The user asked window `win` to close.
    pub fn close(&mut self, win: u32) {
        if let Some(s) = self.surfaces.iter().find(|s| s.window == win && s.role == Role::Toplevel) {
            let t = s.role_obj;
            self.send(t, xdg_toplevel::EV_CLOSE, &[]);
        }
    }

    fn each_pointer(&mut self, f: impl Fn(&mut Client, u32, u32)) {
        let ptrs = self.pointers;
        for p in ptrs.iter().filter(|p| **p != 0) {
            let v = self.objects.get(*p).map_or(0, |o| o.version);
            f(self, *p, v);
        }
    }

    /// The pointer is at `x, y` in window `win` (content pixels); `time`
    /// in ms.
    pub fn pointer_motion(&mut self, win: u32, x: i32, y: i32, time: u32) {
        let Some(s) = self.of_window(win) else { return };
        let (fx, fy) = (wire::fixed_from_int(x), wire::fixed_from_int(y));
        if self.pointer_on != s {
            self.pointer_leave();
            let serial = self.next_serial();
            self.pointer_on = s;
            self.each_pointer(|c, p, v| {
                c.send(p, wl_pointer::EV_ENTER, &[Arg::Uint(serial), Arg::Object(s), Arg::Fixed(fx), Arg::Fixed(fy)]);
                if v >= 5 {
                    c.send(p, wl_pointer::EV_FRAME, &[]);
                }
            });
        }
        self.each_pointer(|c, p, v| {
            c.send(p, wl_pointer::EV_MOTION, &[Arg::Uint(time), Arg::Fixed(fx), Arg::Fixed(fy)]);
            if v >= 5 {
                c.send(p, wl_pointer::EV_FRAME, &[]);
            }
        });
    }

    /// The pointer left this client's surfaces.
    pub fn pointer_leave(&mut self) {
        let s = self.pointer_on;
        if s == 0 {
            return;
        }
        self.pointer_on = 0;
        let serial = self.next_serial();
        self.each_pointer(|c, p, v| {
            c.send(p, wl_pointer::EV_LEAVE, &[Arg::Uint(serial), Arg::Object(s)]);
            if v >= 5 {
                c.send(p, wl_pointer::EV_FRAME, &[]);
            }
        });
    }

    /// A button (Linux code: 0x110 left, 0x111 right) went down or up.
    pub fn pointer_button(&mut self, win: u32, x: i32, y: i32, button: u32, down: bool, time: u32) {
        self.pointer_motion(win, x, y, time);
        if self.pointer_on == 0 {
            return;
        }
        let serial = self.next_serial();
        let state = if down { wl_pointer::BUTTON_STATE_PRESSED } else { wl_pointer::BUTTON_STATE_RELEASED };
        self.each_pointer(|c, p, v| {
            c.send(p, wl_pointer::EV_BUTTON, &[Arg::Uint(serial), Arg::Uint(time), Arg::Uint(button), Arg::Uint(state)]);
            if v >= 5 {
                c.send(p, wl_pointer::EV_FRAME, &[]);
            }
        });
    }

    /// The wheel turned `clicks` (+ is down).
    pub fn pointer_wheel(&mut self, win: u32, clicks: i32, time: u32) {
        if self.of_window(win).is_none() || self.pointer_on == 0 {
            return;
        }
        let value = wire::fixed_from_int(clicks.saturating_mul(10));
        self.each_pointer(|c, p, v| {
            if v >= 5 {
                c.send(p, wl_pointer::EV_AXIS_SOURCE, &[Arg::Uint(wl_pointer::AXIS_SOURCE_WHEEL)]);
            }
            c.send(p, wl_pointer::EV_AXIS, &[Arg::Uint(time), Arg::Uint(wl_pointer::AXIS_VERTICAL_SCROLL), Arg::Fixed(value)]);
            if v >= 5 {
                c.send(p, wl_pointer::EV_FRAME, &[]);
            }
        });
    }

    /// Window `win` got the keys (or lost them: `None`).
    pub fn focus(&mut self, win: Option<u32>) {
        let to = win.and_then(|w| self.of_window(w)).unwrap_or(0);
        if to == self.keys_on {
            return;
        }
        let kbs = self.keyboards;
        if self.keys_on != 0 {
            let (serial, s) = (self.next_serial(), self.keys_on);
            for k in kbs.iter().filter(|k| **k != 0) {
                self.send(*k, wl_keyboard::EV_LEAVE, &[Arg::Uint(serial), Arg::Object(s)]);
            }
        }
        self.keys_on = to;
        if to != 0 {
            let serial = self.next_serial();
            for k in kbs.iter().filter(|k| **k != 0) {
                self.send(*k, wl_keyboard::EV_ENTER, &[Arg::Uint(serial), Arg::Object(to), Arg::Array(&[])]);
                self.send(*k, wl_keyboard::EV_MODIFIERS, &[Arg::Uint(serial), Arg::Uint(0), Arg::Uint(0), Arg::Uint(0), Arg::Uint(0)]);
            }
        }
    }

    /// A key (Linux code) went down or up in the focused window, with the
    /// modifiers (XKB masks) after it.
    pub fn key(&mut self, code: u32, down: bool, mods: Mods, time: u32) {
        if self.keys_on == 0 {
            return;
        }
        let kbs = self.keyboards;
        let serial = self.next_serial();
        let state = if down { wl_keyboard::KEY_STATE_PRESSED } else { wl_keyboard::KEY_STATE_RELEASED };
        for k in kbs.iter().filter(|k| **k != 0) {
            self.send(*k, wl_keyboard::EV_KEY, &[Arg::Uint(serial), Arg::Uint(time), Arg::Uint(code), Arg::Uint(state)]);
            if mods.changed {
                self.send(*k, wl_keyboard::EV_MODIFIERS, &[Arg::Uint(serial), Arg::Uint(mods.depressed), Arg::Uint(0), Arg::Uint(mods.locked), Arg::Uint(0)]);
            }
        }
    }

    /// The client went away: its windows close and its pools are given
    /// back.
    pub fn end(&mut self, host: &mut impl Host) {
        for s in self.surfaces.iter_mut() {
            if s.window != 0 {
                host.close(s.window);
                s.window = 0;
            }
        }
        for p in self.pools.iter_mut() {
            if p.used {
                host.release(p.mem);
                *p = Pool::default();
            }
        }
        self.ninfd = 0;
        self.noutfd = 0;
        self.outlen = 0;
    }
}

/// Modifier state for `key`: XKB masks (Shift 1, Lock 2, Control 4,
/// Mod1/Alt 8, Mod4 64, Mod5/AltGr 128).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub depressed: u32,
    pub locked: u32,
    /// Send them with this key.
    pub changed: bool,
}
