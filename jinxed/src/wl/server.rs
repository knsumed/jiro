//! The Wayland compositor's side of one client: its objects, surfaces,
//! memory pools and windows, the requests it sends and the events it
//! gets. Everything the compositor needs from jinxed (windows on the
//! desktop, memfds, the keymap) goes through `Host`, so this file is tested
//! on the host.
//!
//! What a client gets:
//! - wl_compositor, wl_surface, wl_region, wl_callback (frame callbacks);
//! - wl_shm with ARGB8888 and XRGB8888 pools in memfds;
//! - xdg_wm_base: toplevels become arcane windows (arcane draws the frame,
//!   so xdg-decoration and KDE's older protocol answer "server side");
//!   popups (menus) and
//!   subsurfaces are drawn in their toplevel's window, as layers on it,
//!   cut to the window; the window is the toplevel's window geometry;
//! - wl_seat with a pointer and a keyboard (an XKB keymap from jinxed): the
//!   pointer goes to the topmost layer under it that takes input (input
//!   regions are whole or empty); a click outside an open menu closes it;
//! - zwp_linux_dmabuf_v1, if programs can draw with the host's GPU: its
//!   pictures (`lx::drm`) become buffers;
//! - wl_output (the screen) and wl_data_device_manager (accepted, nothing
//!   copied yet).
//!
//! The versions offered are the ones handled here (`GLOBALS`), never more
//! than the protocol files say: new protocol files only add messages of
//! higher versions, which no client is offered until this file handles
//! them.

use super::objects::{Object, Objects, MAX_CLIENT_IDS};
use super::proto::{self, *};
use super::wire::{self, Arg, Args, WireError, HEADER, MAX_MESSAGE};
use crate::gfx::Rect;

pub const IN_MAX: usize = 2 * MAX_MESSAGE;
pub const OUT_MAX: usize = 16 << 10;
pub const MAX_SURFACES: usize = 32;
pub const MAX_POOLS: usize = 32;
pub const MAX_BUFFERS: usize = 64;
/// Files waiting in either direction.
pub const MAX_FDS: usize = 32;
/// Frame callbacks per surface.
const MAX_FRAMES: usize = 8;
const TITLE_MAX: usize = 64;
/// Seat objects of one kind (pointers, keyboards) per client.
const MAX_SEAT_OBJECTS: usize = 4;
/// The largest buffer, each way.
const BUFFER_MAX: i32 = 8192;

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

/// One surface's pixels in a window: its top left corner at `x, y` of the
/// window's content. Layers are drawn in order, ARGB ones blended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layer {
    pub view: View,
    pub x: i32,
    pub y: i32,
}

/// Layers per window: a toplevel, its subsurfaces and menus.
pub const MAX_LAYERS: usize = 8;

/// What the compositor asks of jinxed.
pub trait Host {
    /// A new window `w` x `h` (content) titled `title`; its id, 0 if none.
    fn open(&mut self, title: &[u8], w: i32, h: i32) -> u32;
    fn close(&mut self, win: u32);
    fn retitle(&mut self, win: u32, title: &[u8]);
    /// Draws the layers into the window, made `w` x `h`; only `dirty` (in
    /// the window) changed since the last call. False if they can't be
    /// read.
    fn show(&mut self, win: u32, w: i32, h: i32, layers: &[Layer], dirty: Rect) -> bool;
    /// jinxed keeps the memfd for a pool; false if `f` is not one.
    fn keep(&mut self, f: FdRef) -> bool;
    fn release(&mut self, f: FdRef);
    /// The memfd holding the XKB keymap of the layout chosen, and its size.
    fn keymap(&mut self) -> Option<(FdRef, u32)>;
    /// The screen, in pixels.
    fn screen(&self) -> (i32, i32);
    /// The memfd holding the table of `PICTURES`, and its size, if this
    /// client can draw with the host's GPU.
    fn gpu(&mut self) -> Option<(FdRef, u32)>;
    /// Is `f` memory of the GPU's that holds a picture of `w` x `h`, its
    /// rows `stride` bytes apart from byte `offset` on?
    fn picture(&self, f: FdRef, w: i32, h: i32, offset: u32, stride: u32) -> bool;
}

/// The pictures of the GPU's a window can show, as the table of
/// `zwp_linux_dmabuf_v1` has them: DRM's name of the format, zero, and the
/// modifier in two halves (rows one after the other; or not told).
pub const PICTURES: [[u32; 4]; 4] = [[XR24, 0, 0, 0], [AR24, 0, 0, 0], [XR24, 0, u32::MAX, 0xFF_FFFF], [AR24, 0, u32::MAX, 0xFF_FFFF]];
const XR24: u32 = u32::from_le_bytes(*b"XR24");
const AR24: u32 = u32::from_le_bytes(*b"AR24");

/// The globals: name (index + 1), interface, the version handled here.
pub const GLOBALS: [(u16, u32); 11] = [
    (wl_compositor::ID, 5),
    (wl_subcompositor::ID, 1),
    (wl_shm::ID, 1),
    (wl_seat::ID, 7),
    (wl_output::ID, 4),
    (wl_data_device_manager::ID, 3),
    (xdg_wm_base::ID, 5),
    (zxdg_decoration_manager_v1::ID, 1),
    (wp_viewporter::ID, 1),
    (org_kde_kwin_server_decoration_manager::ID, 1),
    // Only with a GPU (`Host::gpu`).
    (zwp_linux_dmabuf_v1::ID, 4),
];

fn offered(i: usize) -> u32 {
    let (iface, v) = GLOBALS[i];
    v.min(proto::INTERFACES[iface as usize].version)
}

/// What a `wp_viewport` asks of its surface: the part of the buffer shown
/// (`crop`, x y w h in buffer pixels; w 0: all of it) and the surface's
/// size (`size`; 0: the part's). jinxed does not scale: a size larger than
/// the part shows the part, a smaller one shows its top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct Viewport {
    crop: [i32; 4],
    size: [i32; 2],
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
    /// The buffer shown, kept by the compositor until another replaces
    /// it (then released).
    current: u32,
    /// A subsurface's or a menu's parent surface (its id; 0: none, or
    /// gone: not shown).
    parent: u32,
    /// A subsurface: its place on its parent's buffer; a menu: its place
    /// on its parent's window geometry.
    x: i32,
    y: i32,
    /// Window geometry: the part of the buffer that is the window (no
    /// shadows); w 0: all of it.
    geom: [i32; 4],
    /// The pointer may land on it (input region not empty).
    input: bool,
    /// The wl_subsurface object (0: none or destroyed).
    sub: u32,
    /// Created after older surfaces: layers stack in this order.
    order: u32,
    /// A menu told to close (popup_done sent).
    done: bool,
    /// The buffer attached since the last commit (`attached` tells it
    /// changed; 0 then means none).
    pending: u32,
    attached: bool,
    xdg: u32,
    role_obj: u32,
    role: Role,
    /// A toplevel: the size the user wants it at (0, 0: its own), and
    /// whether that fills the screen.
    wanted: (i32, i32, bool),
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
    /// Its wp_viewport (0: none); what it asks, set and since the last
    /// commit.
    viewport: u32,
    vp_now: Viewport,
    vp_next: Viewport,
    /// What changed since the last commit, in buffer pixels.
    damage: Rect,
    /// A buffer scale or transform was asked for: its own coordinates are
    /// not its buffer's.
    scaled: bool,
    /// A toplevel: how its window was last laid out (`layout`; 0: draw all
    /// of it next time).
    laid: u64,
}

impl Default for Surface {
    fn default() -> Surface {
        Surface {
            id: 0,
            current: 0,
            parent: 0,
            x: 0,
            y: 0,
            geom: [0; 4],
            input: true,
            sub: 0,
            order: 0,
            done: false,
            pending: 0,
            attached: false,
            xdg: 0,
            role_obj: 0,
            role: Role::None,
            wanted: (0, 0, false),
            configured: false,
            acked: false,
            window: 0,
            title: [0; TITLE_MAX],
            title_len: 0,
            frames: [0; MAX_FRAMES],
            nframes: 0,
            viewport: 0,
            vp_now: Viewport::default(),
            vp_next: Viewport::default(),
            damage: Rect::EMPTY,
            scaled: false,
            laid: 0,
            due: [0; MAX_FRAMES],
            ndue: 0,
        }
    }
}

/// Where a menu goes (xdg_positioner).
#[derive(Clone, Copy, Default)]
struct Positioner {
    id: u32,
    w: i32,
    h: i32,
    anchor_rect: [i32; 4],
    anchor: u32,
    gravity: u32,
    offset: (i32, i32),
}

const MAX_POSITIONERS: usize = 8;

/// What a buffer of the GPU's is made of (zwp_linux_buffer_params_v1).
#[derive(Clone, Copy, Default)]
struct Params {
    id: u32,
    /// Its one plane, until a buffer has it.
    mem: FdRef,
    offset: u32,
    stride: u32,
    used: bool,
}

const MAX_PARAMS: usize = 8;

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
/// fresh client: jinxed puts it in frames of its own.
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
    positioners: [Positioner; MAX_POSITIONERS],
    params: [Params; MAX_PARAMS],
    pointers: [u32; MAX_SEAT_OBJECTS],
    keyboards: [u32; MAX_SEAT_OBJECTS],
    /// Surfaces made so far (their `order`).
    made: u32,
    serial: u32,
    /// The pointer is over this surface (its id).
    pointer_on: u32,
    keys_on: u32,
    /// A protocol error was sent: the connection ends once it is out.
    pub dead: bool,
    /// The size a new window is offered (0, 0: the client chooses); set
    /// by the compositor to fit the screen.
    pub first_size: (i32, i32),
}

fn msg_of(o: Object, opcode: u16) -> Option<&'static Message> {
    proto::INTERFACES.get(o.iface as usize)?.requests.get(opcode as usize)
}

/// `x, y, w, h` from a client (any numbers; `i32::MAX` for "all" is common),
/// cut to what a buffer can hold.
fn in_buffer(x: i32, y: i32, w: i32, h: i32) -> Rect {
    let cut = |v: i32| v.clamp(0, BUFFER_MAX);
    let (x0, y0) = (cut(x), cut(y));
    Rect::new(x0, y0, cut(x.saturating_add(w)) - x0, cut(y.saturating_add(h)) - y0)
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
        // In place (no copies on jinxed's small stacks).
        self.surfaces.fill(Surface::default());
        self.pools.fill(Pool::default());
        self.buffers.fill(Buffer::default());
        self.inlen = 0;
        self.infds.fill(FdRef::NONE);
        self.ninfd = 0;
        self.outlen = 0;
        self.outfds.fill((FdRef::NONE, 0));
        self.noutfd = 0;
        self.positioners.fill(Positioner::default());
        self.params.fill(Params::default());
        self.pointers.fill(0);
        self.keyboards.fill(0);
        self.made = 0;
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
        let planes = self.params.iter().map(|p| p.mem);
        pools.chain(planes).chain(queued).chain(going).filter(|f| f.is_mem())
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
                let gpu = host.gpu().is_some();
                for (i, (g, _)) in GLOBALS.iter().enumerate().filter(|(_, g)| gpu || g.0 != zwp_linux_dmabuf_v1::ID) {
                    let name = proto::INTERFACES[*g as usize].name.as_bytes();
                    self.send(reg, wl_registry::EV_GLOBAL, &[Arg::Uint(i as u32 + 1), Arg::Str(Some(name)), Arg::Uint(offered(i))]);
                }
            }
            (wl_registry::ID, wl_registry::REQ_BIND) => self.bind(host, a),
            (wl_compositor::ID, wl_compositor::REQ_CREATE_SURFACE) => {
                let id = a.new_id(0).unwrap_or(0);
                self.made = self.made.wrapping_add(1);
                let order = self.made;
                match self.surfaces.iter().position(|s| s.id == 0) {
                    Some(i) => self.surfaces[i] = Surface { id, order, ..Surface::default() },
                    None => self.error(1, wl_display::ERROR_NO_MEMORY, b"too many surfaces"),
                }
            }
            (wl_surface::ID, _) => self.surface_request(host, object, opcode, a),
            // A region is only whole or empty here: data 1 once a rectangle
            // was added.
            (wl_region::ID, wl_region::REQ_ADD) => {
                if a.int(3).unwrap_or(0) > 0 && a.int(4).unwrap_or(0) > 0 {
                    self.objects.set_data(object, 1);
                }
            }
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
                self.send_keymap(id, host);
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
                let parent = a.object(2).unwrap_or(0);
                let id = a.new_id(0).unwrap_or(0);
                if self.surface_index(parent).is_none() || parent == self.surfaces[i].id || self.below(parent, self.surfaces[i].id) {
                    self.error(object, wl_subcompositor::ERROR_BAD_PARENT, b"bad parent");
                    return;
                }
                self.objects.set_data(id, i as u32);
                let s = &mut self.surfaces[i];
                (s.role, s.sub, s.parent, s.x, s.y) = (Role::Subsurface, id, parent, 0, 0);
            }
            (wl_subsurface::ID, wl_subsurface::REQ_SET_POSITION) => {
                let i = o.data as usize;
                if self.surfaces[i].sub == object {
                    self.surfaces[i].x = a.int(0).unwrap_or(0);
                    self.surfaces[i].y = a.int(1).unwrap_or(0);
                }
            }
            (wl_subsurface::ID, wl_subsurface::REQ_DESTROY) => {
                let i = o.data as usize;
                if self.surfaces[i].sub == object {
                    // Unmapped: off its window, its buffer given back.
                    let r = self.root(i);
                    let s = &mut self.surfaces[i];
                    (s.sub, s.parent) = (0, 0);
                    self.release_current(i);
                    if let Some(r) = r {
                        self.recompose(host, r, None);
                    }
                }
            }
            (xdg_wm_base::ID, xdg_wm_base::REQ_CREATE_POSITIONER) => {
                let id = a.new_id(0).unwrap_or(0);
                match self.positioners.iter().position(|p| p.id == 0) {
                    Some(k) => {
                        self.positioners[k] = Positioner { id, ..Positioner::default() };
                        self.objects.set_data(id, k as u32);
                    }
                    None => self.error(1, wl_display::ERROR_NO_MEMORY, b"too many positioners"),
                }
            }
            (xdg_positioner::ID, _) => self.positioner_request(object, o, opcode, a),
            (xdg_popup::ID, xdg_popup::REQ_GRAB | xdg_popup::REQ_REPOSITION) => {
                if opcode == xdg_popup::REQ_REPOSITION {
                    let i = o.data as usize;
                    if let Some(p) = a.object(0).and_then(|p| self.positioner_of(p)) {
                        self.place_popup(i, p);
                        let token = a.uint(1).unwrap_or(0);
                        self.send(object, xdg_popup::EV_REPOSITIONED, &[Arg::Uint(token)]);
                        self.configure(i);
                    }
                }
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
                let i = o.data as usize;
                let s = &mut self.surfaces[i];
                if s.role_obj == object {
                    let win = s.window;
                    s.role_obj = 0;
                    s.window = 0;
                    s.configured = false;
                    s.acked = false;
                    s.wanted = (0, 0, false);
                    if win != 0 {
                        host.close(win);
                    }
                    if s.role == Role::Popup {
                        let root = self.root(i);
                        self.surfaces[i].parent = 0;
                        self.release_current(i);
                        if let Some(r) = root {
                            self.recompose(host, r, None);
                        }
                    } else {
                        self.release_current(i);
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
            (org_kde_kwin_server_decoration_manager::ID, org_kde_kwin_server_decoration_manager::REQ_CREATE) => {
                let id = a.new_id(0).unwrap_or(0);
                self.send(id, org_kde_kwin_server_decoration::EV_MODE, &[Arg::Uint(org_kde_kwin_server_decoration::MODE_SERVER)]);
            }
            (org_kde_kwin_server_decoration::ID, org_kde_kwin_server_decoration::REQ_REQUEST_MODE) => {
                // GTK asks again, for ever, until it has what it asked for:
                // told yes, even if arcane's bar stays.
                let mode = a.uint(0).unwrap_or(org_kde_kwin_server_decoration::MODE_SERVER);
                self.send(object, org_kde_kwin_server_decoration::EV_MODE, &[Arg::Uint(mode)]);
            }
            (wp_viewporter::ID, wp_viewporter::REQ_GET_VIEWPORT) => {
                let id = a.new_id(0).unwrap_or(0);
                let Some(i) = a.object(1).and_then(|s| self.surface_index(s)) else {
                    self.error(object, wl_display::ERROR_INVALID_OBJECT, b"not a surface");
                    return;
                };
                if self.surfaces[i].viewport != 0 {
                    self.error(object, wp_viewporter::ERROR_VIEWPORT_EXISTS, b"surface has a viewport");
                    return;
                }
                self.surfaces[i].viewport = id;
                self.objects.set_data(id, i as u32);
            }
            (wp_viewport::ID, _) => self.viewport_request(object, o, opcode, a),
            (zwp_linux_dmabuf_v1::ID, zwp_linux_dmabuf_v1::REQ_CREATE_PARAMS) => {
                let id = a.new_id(0).unwrap_or(0);
                match self.params.iter().position(|p| p.id == 0) {
                    Some(k) => {
                        self.params[k] = Params { id, ..Params::default() };
                        self.objects.set_data(id, k as u32);
                    }
                    None => self.error(1, wl_display::ERROR_NO_MEMORY, b"too many buffers to come"),
                }
            }
            (zwp_linux_dmabuf_v1::ID, zwp_linux_dmabuf_v1::REQ_GET_DEFAULT_FEEDBACK | zwp_linux_dmabuf_v1::REQ_GET_SURFACE_FEEDBACK) => {
                self.feedback(a.new_id(0).unwrap_or(0), host);
            }
            (zwp_linux_buffer_params_v1::ID, _) => self.params_request(host, object, o, opcode, a, fds),
            // Everything else is accepted and has nothing to show yet:
            // subsurface stacking, cursors, the data device, window
            // states, pongs, destructors.
            _ => {}
        }
    }

    /// Tells object `id` which GPU to draw with, and what a window can show.
    fn feedback(&mut self, id: u32, host: &mut impl Host) {
        use zwp_linux_dmabuf_feedback_v1::*;
        let Some((table, size)) = host.gpu() else { return };
        let device = crate::linux::drm::NODE.to_le_bytes();
        // Every line of the table.
        let mut lines = [0u8; PICTURES.len() * 2];
        lines.chunks_exact_mut(2).enumerate().for_each(|(i, l)| l[0] = i as u8);
        self.send_fd(id, EV_FORMAT_TABLE, &[Arg::Fd(0), Arg::Uint(size)], table);
        self.send(id, EV_MAIN_DEVICE, &[Arg::Array(&device)]);
        self.send(id, EV_TRANCHE_TARGET_DEVICE, &[Arg::Array(&device)]);
        self.send(id, EV_TRANCHE_FORMATS, &[Arg::Array(&lines)]);
        self.send(id, EV_TRANCHE_FLAGS, &[Arg::Uint(0)]);
        self.send(id, EV_TRANCHE_DONE, &[]);
        self.send(id, EV_DONE, &[]);
    }

    /// The plane of a buffer to come, then the buffer.
    fn params_request(&mut self, host: &mut impl Host, object: u32, o: Object, opcode: u16, a: &Args, fds: &[FdRef; 4]) {
        use zwp_linux_buffer_params_v1::*;
        let k = o.data as usize;
        let p = self.params[k];
        match opcode {
            REQ_DESTROY => {
                if p.mem.is_mem() {
                    host.release(p.mem);
                }
                self.params[k] = Params::default();
            }
            _ if p.used => self.error(object, ERROR_ALREADY_USED, b"these made a buffer"),
            REQ_ADD => {
                if a.uint(1) != Some(0) {
                    self.error(object, ERROR_PLANE_IDX, b"one plane");
                } else if p.mem.is_mem() {
                    self.error(object, ERROR_PLANE_SET, b"plane set twice");
                } else if !host.keep(fds[0]) {
                    self.error(object, ERROR_INVALID_WL_BUFFER, b"not a picture of the GPU's");
                } else {
                    let plane = &mut self.params[k];
                    (plane.mem, plane.offset, plane.stride) = (fds[0], a.uint(2).unwrap_or(0), a.uint(3).unwrap_or(0));
                }
            }
            REQ_CREATE | REQ_CREATE_IMMED => {
                if !p.mem.is_mem() {
                    self.error(object, ERROR_INCOMPLETE, b"no plane");
                    return;
                }
                self.params[k].used = true;
                let now = opcode == REQ_CREATE_IMMED;
                let n = now as usize;
                let (w, h, flags) = (a.int(n).unwrap_or(0), a.int(n + 1).unwrap_or(0), a.uint(n + 3).unwrap_or(1));
                let format = match a.uint(n + 2) {
                    Some(XR24) => Some(wl_shm::FORMAT_XRGB8888),
                    Some(AR24) => Some(wl_shm::FORMAT_ARGB8888),
                    _ => None,
                };
                let format = format.filter(|_| flags == 0 && w <= BUFFER_MAX && h <= BUFFER_MAX && host.picture(p.mem, w, h, p.offset, p.stride));
                let places = self.pools.iter().position(|p| !p.used).zip(self.buffers.iter().position(|b| b.id == 0));
                let (Some(format), Some((pool, slot))) = (format, places) else {
                    if now {
                        self.error(object, ERROR_INVALID_WL_BUFFER, b"no buffer of that");
                    } else {
                        self.send(object, EV_FAILED, &[]);
                    }
                    return;
                };
                let id = if now { a.new_id(0) } else { self.objects.insert_server(Object { iface: wl_buffer::ID, version: 1, data: 0 }) };
                let Some(id) = id else {
                    self.send(object, EV_FAILED, &[]);
                    return;
                };
                // A pool of one buffer, that its client has no name for: it
                // keeps the memory from here on.
                self.params[k].mem = FdRef::NONE;
                let (stride, offset) = (p.stride as i32, p.offset as i32);
                self.pools[pool] = Pool { id: 0, used: true, mem: p.mem, size: stride * h, buffers: 1 };
                self.buffers[slot] = Buffer { id, pool: pool as u16, offset, w, h, stride, format };
                self.objects.set_data(id, slot as u32);
                if !now {
                    self.send(object, EV_CREATED, &[Arg::NewId(id)]);
                }
            }
            _ => {}
        }
    }

    /// set_source, set_destination and destroy of a wp_viewport.
    fn viewport_request(&mut self, object: u32, o: Object, opcode: u16, a: &Args) {
        let i = o.data as usize;
        let ours = self.surfaces.get(i).is_some_and(|s| s.id != 0 && s.viewport == object);
        if opcode == wp_viewport::REQ_DESTROY {
            if ours {
                let s = &mut self.surfaces[i];
                s.viewport = 0;
                s.vp_next = Viewport::default();
            }
            return;
        }
        if !ours {
            self.error(object, wp_viewport::ERROR_NO_SURFACE, b"its surface is gone");
            return;
        }
        let int = |k: usize| a.int(k).unwrap_or(0);
        if opcode == wp_viewport::REQ_SET_SOURCE {
            // Fixed point (24.8); all -1: unset.
            let [x, y, w, h] = [int(0), int(1), int(2), int(3)];
            if [x, y, w, h] == [-256; 4] {
                self.surfaces[i].vp_next.crop = [0; 4];
            } else if x < 0 || y < 0 || w <= 0 || h <= 0 {
                self.error(object, wp_viewport::ERROR_BAD_VALUE, b"bad source");
            } else {
                // Whole pixels: the part rounded out.
                self.surfaces[i].vp_next.crop = [x >> 8, y >> 8, (x + w + 255) / 256 - (x >> 8), (y + h + 255) / 256 - (y >> 8)];
            }
        } else if opcode == wp_viewport::REQ_SET_DESTINATION {
            let (w, h) = (int(0), int(1));
            if (w, h) == (-1, -1) {
                self.surfaces[i].vp_next.size = [0; 2];
            } else if w <= 0 || h <= 0 {
                self.error(object, wp_viewport::ERROR_BAD_VALUE, b"bad destination");
            } else {
                self.surfaces[i].vp_next.size = [w, h];
            }
        }
    }

    fn bind(&mut self, host: &mut impl Host, a: &Args) {
        let (name, iface, version, id) = (a.uint(0).unwrap_or(0), a.str(1).flatten().unwrap_or(b""), a.uint(2).unwrap_or(0), a.new_id(3).unwrap_or(0));
        let Some(g) = (name as usize).checked_sub(1).filter(|g| *g < GLOBALS.len()) else {
            self.error(1, wl_display::ERROR_INVALID_OBJECT, b"no such global");
            return;
        };
        let i = GLOBALS[g].0;
        if i == zwp_linux_dmabuf_v1::ID && host.gpu().is_none() {
            self.error(1, wl_display::ERROR_INVALID_OBJECT, b"no such global");
            return;
        }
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
            // From version 4 on it asks for more (`feedback`).
            zwp_linux_dmabuf_v1::ID if version < 4 => {
                for [format, _, low, high] in PICTURES {
                    if version >= 3 {
                        self.send(id, zwp_linux_dmabuf_v1::EV_MODIFIER, &[Arg::Uint(format), Arg::Uint(high), Arg::Uint(low)]);
                    } else if low == 0 {
                        self.send(id, zwp_linux_dmabuf_v1::EV_FORMAT, &[Arg::Uint(format)]);
                    }
                }
            }
            org_kde_kwin_server_decoration_manager::ID => {
                let server = org_kde_kwin_server_decoration_manager::MODE_SERVER;
                self.send(id, org_kde_kwin_server_decoration_manager::EV_DEFAULT_MODE, &[Arg::Uint(server)]);
            }
            wl_seat::ID => {
                let caps = wl_seat::CAPABILITY_POINTER | wl_seat::CAPABILITY_KEYBOARD;
                self.send(id, wl_seat::EV_CAPABILITIES, &[Arg::Uint(caps)]);
                if version >= 2 {
                    self.send(id, wl_seat::EV_NAME, &[Arg::Str(Some(b"seat0"))]);
                }
            }
            wl_output::ID => {
                self.output_size(id, host.screen());
                if version >= 2 {
                    self.send(id, wl_output::EV_SCALE, &[Arg::Int(1)]);
                }
                if version >= 4 {
                    self.send(id, wl_output::EV_NAME, &[Arg::Str(Some(b"screen-1"))]);
                    self.send(id, wl_output::EV_DESCRIPTION, &[Arg::Str(Some(b"arcane's screen"))]);
                }
                if version >= 2 {
                    self.send(id, wl_output::EV_DONE, &[]);
                }
            }
            _ => {}
        }
    }

    /// Tells output `id` how large the screen is.
    fn output_size(&mut self, id: u32, (w, h): (i32, i32)) {
        // About 96 dots per inch.
        let (mw, mh) = (w * 254 / 960, h * 254 / 960);
        self.send(id, wl_output::EV_GEOMETRY, &[
            Arg::Int(0), Arg::Int(0), Arg::Int(mw), Arg::Int(mh),
            Arg::Int(wl_output::SUBPIXEL_UNKNOWN as i32), Arg::Str(Some(b"arcane")), Arg::Str(Some(b"screen")),
            Arg::Int(wl_output::TRANSFORM_NORMAL as i32),
        ]);
        let flags = wl_output::MODE_CURRENT | wl_output::MODE_PREFERRED;
        self.send(id, wl_output::EV_MODE, &[Arg::Uint(flags), Arg::Int(w), Arg::Int(h), Arg::Int(60_000)]);
    }

    /// The screen has another size: every output the client has is told.
    pub fn new_screen(&mut self, host: &impl Host) {
        // Not a client that reads nothing: it would be cut off for that.
        let mut from = if self.outlen < self.out.len() / 2 { 0 } else { u32::MAX };
        // One at a time: sending needs the client whole.
        loop {
            let next = self.objects.iter().find(|(id, o)| *id >= from && o.iface == wl_output::ID).map(|(id, o)| (id, o.version));
            let Some((id, version)) = next else { return };
            self.output_size(id, host.screen());
            if version >= 2 {
                self.send(id, wl_output::EV_DONE, &[]);
            }
            from = id + 1;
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
            wl_surface::REQ_DAMAGE | wl_surface::REQ_DAMAGE_BUFFER => {
                let s = &mut self.surfaces[i];
                let [x, y, w, h] = [0, 1, 2, 3].map(|k| a.int(k).unwrap_or(0));
                // In the surface's coordinates: the buffer's, unless it is
                // scaled or cut (then all of it).
                let all = opcode == wl_surface::REQ_DAMAGE && (s.scaled || s.vp_next != Viewport::default());
                s.damage = s.damage.union(if all { Rect::new(0, 0, BUFFER_MAX, BUFFER_MAX) } else { in_buffer(x, y, w, h) });
            }
            wl_surface::REQ_SET_BUFFER_SCALE => self.surfaces[i].scaled |= a.int(0) != Some(1),
            wl_surface::REQ_SET_BUFFER_TRANSFORM => self.surfaces[i].scaled |= a.int(0) != Some(0),
            wl_surface::REQ_COMMIT => self.commit(host, i),
            wl_surface::REQ_SET_INPUT_REGION => {
                let r = a.object(0).unwrap_or(0);
                self.surfaces[i].input = r == 0 || self.objects.get(r).is_some_and(|o| o.data == 1);
            }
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
                // Its subsurfaces and menus are shown no more.
                for c in self.surfaces.iter_mut().filter(|c| c.id != 0 && c.parent == s.id) {
                    c.parent = 0;
                }
                let root = self.root(i).filter(|&r| r != i);
                if s.current != 0 {
                    self.send(s.current, wl_buffer::EV_RELEASE, &[]);
                }
                if self.pointer_on == s.id {
                    self.pointer_on = 0;
                }
                if self.keys_on == s.id {
                    self.keys_on = 0;
                }
                self.surfaces[i] = Surface::default();
                if let Some(r) = root {
                    self.recompose(host, r, None);
                }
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
            && w <= BUFFER_MAX
            && h <= BUFFER_MAX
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

    /// What surface `i` shows: its buffer, cut by its viewport.
    fn surface_view(&self, i: usize) -> Option<View> {
        let s = &self.surfaces[i];
        let mut v = self.view(s.current)?;
        let [x, y, w, h] = s.vp_now.crop;
        if w > 0 {
            // Inside the buffer (a part beyond it is cut, not an error).
            let (x, y) = (x.clamp(0, v.w), y.clamp(0, v.h));
            v.offset += y as u64 * v.stride as u64 + x as u64 * 4;
            (v.w, v.h) = (w.min(v.w - x), h.min(v.h - y));
        }
        let [sw, sh] = s.vp_now.size;
        if sw > 0 {
            (v.w, v.h) = (sw.min(v.w), sh.min(v.h));
        }
        (v.w > 0 && v.h > 0).then_some(v)
    }

    fn configure(&mut self, i: usize) {
        let s = self.surfaces[i];
        let serial = self.next_serial();
        if s.role == Role::Toplevel {
            if self.objects.get(s.role_obj).is_some_and(|o| o.version >= 5) {
                self.send(s.role_obj, xdg_toplevel::EV_WM_CAPABILITIES, &[Arg::Array(&[])]);
            }
            let mut states = [0; 8];
            states[..4].copy_from_slice(&xdg_toplevel::STATE_ACTIVATED.to_le_bytes());
            states[4..].copy_from_slice(&xdg_toplevel::STATE_MAXIMIZED.to_le_bytes());
            // A first size that fits the screen; later the client's own, or
            // the one the user wants.
            let (w, h) = if s.window == 0 { self.first_size } else { (s.wanted.0, s.wanted.1) };
            let states = &states[..if s.wanted.2 { 8 } else { 4 }];
            self.send(s.role_obj, xdg_toplevel::EV_CONFIGURE, &[Arg::Int(w), Arg::Int(h), Arg::Array(states)]);
        }
        if s.role == Role::Popup {
            let (w, h) = (s.geom[2], s.geom[3]);
            self.send(s.role_obj, xdg_popup::EV_CONFIGURE, &[Arg::Int(s.x), Arg::Int(s.y), Arg::Int(w), Arg::Int(h)]);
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
        s2.vp_now = s2.vp_next;
        s2.damage = Rect::EMPTY;
        let xdg = matches!(s.role, Role::Toplevel | Role::Popup) && s.role_obj != 0;
        if xdg && !s.configured {
            if s.attached && s.pending != 0 {
                self.error(s.xdg, xdg_surface::ERROR_UNCONFIGURED_BUFFER, b"buffer before the first configure");
                return;
            }
            self.configure(i);
            return;
        }
        if xdg && !s.acked {
            if s.attached && s.pending != 0 {
                self.send(s.pending, wl_buffer::EV_RELEASE, &[]);
            }
            return;
        }
        if s.attached {
            if s.pending != s.current {
                self.release_current(i);
            }
            if s.pending != 0 && self.view(s.pending).is_none() {
                return;
            }
            self.surfaces[i].current = s.pending;
        }
        if s.role == Role::Toplevel && s.role_obj != 0 && s.attached && s.pending == 0 {
            // Unmapped: the window goes until a new first commit.
            if s.window != 0 {
                host.close(s.window);
            }
            let t = &mut self.surfaces[i];
            t.window = 0;
            t.configured = false;
            t.acked = false;
            t.wanted = (0, 0, false);
            return;
        }
        let Some(r) = self.root(i) else {
            // Not shown (yet): the buffer comes back at once.
            if s.attached && s.pending != 0 {
                self.surfaces[i].current = 0;
                self.send(s.pending, wl_buffer::EV_RELEASE, &[]);
            }
            return;
        };
        // A new buffer and not a word on what changed: all of it.
        let all = s.attached && s.damage.is_empty();
        self.recompose(host, r, Some((i, if all { Rect::new(0, 0, BUFFER_MAX, BUFFER_MAX) } else { s.damage })));
    }

    /// Gives back the buffer surface `i` shows.
    fn release_current(&mut self, i: usize) {
        let b = core::mem::take(&mut self.surfaces[i].current);
        if b != 0 && self.objects.get(b).is_some() {
            self.send(b, wl_buffer::EV_RELEASE, &[]);
        }
    }

    /// The toplevel (index) whose window shows surface `i`, if any.
    fn root(&self, mut i: usize) -> Option<usize> {
        for _ in 0..MAX_SURFACES {
            let s = self.surfaces[i];
            match s.role {
                Role::Toplevel if s.role_obj != 0 => return Some(i),
                Role::Subsurface | Role::Popup if s.parent != 0 => i = self.surface_index(s.parent)?,
                _ => return None,
            }
        }
        None
    }

    /// Is surface `a` (an id) below `b` (its parent, grandparent...)?
    fn below(&self, a: u32, b: u32) -> bool {
        let mut at = a;
        for _ in 0..MAX_SURFACES {
            let Some(i) = self.surface_index(at) else { return false };
            let p = self.surfaces[i].parent;
            if p == b {
                return true;
            }
            if p == 0 {
                return false;
            }
            at = p;
        }
        true
    }

    /// The surfaces shown in toplevel `r`'s window, bottom first, with
    /// their place on the window and their size: (index, x, y, w, h).
    fn layers_of(&self, r: usize, out: &mut [(usize, i32, i32, i32, i32); MAX_LAYERS]) -> usize {
        let top = self.surfaces[r];
        let mut n = 0;
        let add = |c: &Client, i: usize, x: i32, y: i32, out: &mut [(usize, i32, i32, i32, i32); MAX_LAYERS], n: &mut usize| {
            if let Some(v) = (c.surfaces[i].current != 0).then(|| c.surface_view(i)).flatten() {
                if *n < MAX_LAYERS {
                    out[*n] = (i, x, y, v.w, v.h);
                    *n += 1;
                }
            }
        };
        add(self, r, -top.geom[0], -top.geom[1], out, &mut n);
        // Children after their parent: subsurfaces, then menus, oldest
        // first; a few levels deep.
        let mut level_start = 0;
        for _ in 0..4 {
            let level_end = n;
            for role in [Role::Subsurface, Role::Popup] {
                for k in level_start..level_end {
                    let (pi, px, py, _, _) = out[k];
                    let parent = self.surfaces[pi];
                    let mut kids: [(u32, usize); MAX_SURFACES] = [(u32::MAX, 0); MAX_SURFACES];
                    let mut nk = 0;
                    for (ci, c) in self.surfaces.iter().enumerate() {
                        if c.id != 0 && c.parent == parent.id && c.role == role && (role != Role::Popup || c.acked) {
                            kids[nk] = (c.order, ci);
                            nk += 1;
                        }
                    }
                    kids[..nk].sort_unstable();
                    for &(_, ci) in &kids[..nk] {
                        let c = self.surfaces[ci];
                        let (x, y) = match role {
                            Role::Popup => (px + parent.geom[0] + c.x - c.geom[0], py + parent.geom[1] + c.y - c.geom[1]),
                            _ => (px + c.x, py + c.y),
                        };
                        add(self, ci, x, y, out, &mut n);
                    }
                }
            }
            level_start = level_end;
            if level_start == n {
                break;
            }
        }
        n
    }

    /// The window's size: the toplevel's window geometry, or its buffer.
    fn window_size(&self, r: usize) -> Option<(i32, i32)> {
        let s = self.surfaces[r];
        let v = self.surface_view(r)?;
        Some(if s.geom[2] > 0 && s.geom[3] > 0 { (s.geom[2].min(v.w), s.geom[3].min(v.h)) } else { (v.w, v.h) })
    }

    /// How window `win` is laid out: a hash (FNV-1a) of its size and its
    /// layers' surfaces, places, sizes and formats, never 0. While it stays
    /// the same, only the surfaces' damage has to be drawn.
    fn layout(&self, win: u32, w: i32, h: i32, found: &[(usize, i32, i32, i32, i32)]) -> u64 {
        let mut k = 0xcbf2_9ce4_8422_2325u64;
        let mut add = |values: &[i32]| {
            for &v in values {
                k = (k ^ v as u32 as u64).wrapping_mul(0x100_0000_01b3);
            }
        };
        add(&[win as i32, w, h]);
        for &(i, x, y, lw, lh) in found {
            let s = &self.surfaces[i];
            let format = self.view(s.current).map_or(0, |v| v.format);
            add(&[s.order as i32, x, y, lw, lh, s.vp_now.crop[0], s.vp_now.crop[1], format as i32]);
        }
        k | 1
    }

    /// Draws toplevel `r`'s window again: all of it if its layout changed,
    /// else what changed on one surface (`changed`: it and its damage).
    fn recompose(&mut self, host: &mut impl Host, r: usize, changed: Option<(usize, Rect)>) {
        let s = self.surfaces[r];
        if s.role != Role::Toplevel || s.role_obj == 0 {
            return;
        }
        let Some((w, h)) = self.window_size(r) else { return };
        let mut win = s.window;
        if win == 0 {
            win = host.open(&s.title[..s.title_len], w, h);
            self.surfaces[r].window = win;
        }
        if win == 0 {
            return;
        }
        let mut found = [(0, 0, 0, 0, 0); MAX_LAYERS];
        let n = self.layers_of(r, &mut found);
        let whole = Rect::new(0, 0, w, h);
        let laid = self.layout(win, w, h, &found[..n]);
        let dirty = if laid != s.laid {
            whole
        } else if let Some((&(i, x, y, lw, lh), d)) = changed.and_then(|(c, d)| Some((found[..n].iter().find(|f| f.0 == c)?, d))) {
            let [cx, cy, ..] = self.surfaces[i].vp_now.crop;
            d.offset(x - cx, y - cy).intersect(Rect::new(x, y, lw, lh)).intersect(whole)
        } else {
            Rect::EMPTY
        };
        if dirty.is_empty() {
            return;
        }
        let mut layers = [Layer { view: View { mem: FdRef::NONE, offset: 0, w: 0, h: 0, stride: 0, format: 0 }, x: 0, y: 0 }; MAX_LAYERS];
        let mut k = 0;
        for &(i, x, y, _, _) in &found[..n] {
            if let Some(view) = self.surface_view(i) {
                layers[k] = Layer { view, x, y };
                k += 1;
            }
        }
        let shown = host.show(win, w, h, &layers[..k], dirty);
        self.surfaces[r].laid = if shown { laid } else { 0 };
    }

    /// Where popup `i` goes by positioner `k`: its place on its parent's
    /// window geometry, kept inside the toplevel's window when it fits.
    fn place_popup(&mut self, i: usize, k: usize) {
        let p = self.positioners[k];
        let [ax, ay, aw, ah] = p.anchor_rect;
        let (mut x, mut y) = match p.anchor {
            xdg_positioner::ANCHOR_TOP => (ax + aw / 2, ay),
            xdg_positioner::ANCHOR_BOTTOM => (ax + aw / 2, ay + ah),
            xdg_positioner::ANCHOR_LEFT => (ax, ay + ah / 2),
            xdg_positioner::ANCHOR_RIGHT => (ax + aw, ay + ah / 2),
            xdg_positioner::ANCHOR_TOP_LEFT => (ax, ay),
            xdg_positioner::ANCHOR_BOTTOM_LEFT => (ax, ay + ah),
            xdg_positioner::ANCHOR_TOP_RIGHT => (ax + aw, ay),
            xdg_positioner::ANCHOR_BOTTOM_RIGHT => (ax + aw, ay + ah),
            _ => (ax + aw / 2, ay + ah / 2),
        };
        let (w, h) = (p.w, p.h);
        match p.gravity {
            xdg_positioner::GRAVITY_TOP => (x, y) = (x - w / 2, y - h),
            xdg_positioner::GRAVITY_BOTTOM => x -= w / 2,
            xdg_positioner::GRAVITY_LEFT => (x, y) = (x - w, y - h / 2),
            xdg_positioner::GRAVITY_RIGHT => y -= h / 2,
            xdg_positioner::GRAVITY_TOP_LEFT => (x, y) = (x - w, y - h),
            xdg_positioner::GRAVITY_BOTTOM_LEFT => x -= w,
            xdg_positioner::GRAVITY_TOP_RIGHT => y -= h,
            xdg_positioner::GRAVITY_BOTTOM_RIGHT => {}
            _ => (x, y) = (x - w / 2, y - h / 2),
        }
        x += p.offset.0;
        y += p.offset.1;
        // Slide into the window: where the parent is on it, and its size.
        if let Some(r) = self.root(i) {
            if let (Some((ww, wh)), Some((px, py))) = (self.window_size(r), self.place_on_window(r, self.surfaces[i].parent)) {
                let (left, top) = (px, py);
                x = x.min(ww - w - left).max(-left);
                y = y.min(wh - h - top).max(-top);
            }
        }
        let s = &mut self.surfaces[i];
        (s.x, s.y) = (x, y);
        if s.geom[2] == 0 {
            s.geom = [0, 0, w, h];
        }
    }

    /// Where surface `id`'s window geometry starts on toplevel `r`'s window.
    fn place_on_window(&self, r: usize, id: u32) -> Option<(i32, i32)> {
        let mut found = [(0, 0, 0, 0, 0); MAX_LAYERS];
        let n = self.layers_of(r, &mut found);
        let i = self.surface_index(id)?;
        let &(_, x, y, _, _) = found[..n].iter().find(|f| f.0 == i)?;
        Some((x + self.surfaces[i].geom[0], y + self.surfaces[i].geom[1]))
    }

    fn positioner_of(&self, id: u32) -> Option<usize> {
        let o = self.objects.get(id).filter(|o| o.iface == xdg_positioner::ID)?;
        Some(o.data as usize).filter(|&k| self.positioners[k].id == id)
    }

    fn positioner_request(&mut self, object: u32, o: Object, opcode: u16, a: &Args) {
        let k = o.data as usize;
        if self.positioners.get(k).is_none_or(|p| p.id != object) {
            return;
        }
        let p = &mut self.positioners[k];
        let int = |n| a.int(n).unwrap_or(0);
        match opcode {
            xdg_positioner::REQ_DESTROY => *p = Positioner::default(),
            xdg_positioner::REQ_SET_SIZE => {
                if int(0) <= 0 || int(1) <= 0 {
                    self.error(object, xdg_positioner::ERROR_INVALID_INPUT, b"size");
                    return;
                }
                (p.w, p.h) = (int(0), int(1));
            }
            xdg_positioner::REQ_SET_ANCHOR_RECT => {
                if int(2) < 0 || int(3) < 0 {
                    self.error(object, xdg_positioner::ERROR_INVALID_INPUT, b"anchor rectangle");
                    return;
                }
                p.anchor_rect = [int(0), int(1), int(2), int(3)];
            }
            xdg_positioner::REQ_SET_ANCHOR => p.anchor = a.uint(0).unwrap_or(0),
            xdg_positioner::REQ_SET_GRAVITY => p.gravity = a.uint(0).unwrap_or(0),
            xdg_positioner::REQ_SET_OFFSET => p.offset = (int(0), int(1)),
            _ => {}
        }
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
                if opcode == xdg_surface::REQ_GET_TOPLEVEL {
                    let s = &mut self.surfaces[i];
                    s.role_obj = id;
                    s.role = Role::Toplevel;
                    return;
                }
                // A menu: on its parent, where its positioner says.
                let parent = a.object(1).and_then(|x| self.objects.get(x)).filter(|x| x.iface == xdg_surface::ID).map(|x| x.data as usize);
                let Some(k) = a.object(2).and_then(|p| self.positioner_of(p)).filter(|&k| self.positioners[k].w > 0) else {
                    self.error(object, xdg_wm_base::ERROR_INVALID_POSITIONER, b"incomplete positioner");
                    return;
                };
                let s = &mut self.surfaces[i];
                s.role_obj = id;
                s.role = Role::Popup;
                match parent.map(|p| self.surfaces[p].id).filter(|&p| p != 0 && p != self.surfaces[i].id) {
                    Some(p) => {
                        self.surfaces[i].parent = p;
                        self.place_popup(i, k);
                    }
                    // No parent (or one we can't show): closed at once.
                    None => {
                        self.send(id, xdg_popup::EV_CONFIGURE, &[Arg::Int(0), Arg::Int(0), Arg::Int(1), Arg::Int(1)]);
                        self.send(id, xdg_popup::EV_POPUP_DONE, &[]);
                    }
                }
            }
            xdg_surface::REQ_SET_WINDOW_GEOMETRY => {
                let g = [a.int(0).unwrap_or(0), a.int(1).unwrap_or(0), a.int(2).unwrap_or(0), a.int(3).unwrap_or(0)];
                if g[2] <= 0 || g[3] <= 0 {
                    self.error(object, xdg_surface::ERROR_INVALID_SIZE, b"window geometry");
                    return;
                }
                self.surfaces[i].geom = g;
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

    /// The user wants window `win` at `w` x `h`.
    pub fn size(&mut self, win: u32, w: i32, h: i32, full: bool) {
        if let Some(i) = self.surfaces.iter().position(|s| s.window == win && s.role == Role::Toplevel) {
            self.surfaces[i].wanted = (w, h, full);
            self.configure(i);
        }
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
        let Some((s, x, y)) = self.surface_at(win, x, y) else { return };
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

    /// The surface under `x, y` in window `win`, and the point on it:
    /// the top layer that takes input there, else the window's own.
    fn surface_at(&self, win: u32, x: i32, y: i32) -> Option<(u32, i32, i32)> {
        let r = self.surfaces.iter().position(|s| s.window == win && s.role == Role::Toplevel)?;
        let mut found = [(0, 0, 0, 0, 0); MAX_LAYERS];
        let n = self.layers_of(r, &mut found);
        for &(i, lx, ly, w, h) in found[..n].iter().rev() {
            let s = self.surfaces[i];
            let inside = x >= lx && y >= ly && x < lx + w && y < ly + h;
            if inside && (s.input || s.role != Role::Subsurface) {
                return Some((s.id, x - lx, y - ly));
            }
        }
        let t = self.surfaces[r];
        Some((t.id, x + t.geom[0], y + t.geom[1]))
    }

    /// Closes the menus open on window `win`; were there any?
    fn close_popups(&mut self, win: u32) -> bool {
        let Some(r) = self.surfaces.iter().position(|s| s.window == win && s.role == Role::Toplevel) else { return false };
        let mut any = false;
        for i in 0..MAX_SURFACES {
            let s = self.surfaces[i];
            if s.id != 0 && s.role == Role::Popup && s.parent != 0 && !s.done && self.root(i) == Some(r) {
                self.surfaces[i].done = true;
                self.send(s.role_obj, xdg_popup::EV_POPUP_DONE, &[]);
                any = true;
            }
        }
        any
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
        // A press outside the open menus closes them, and goes no further.
        let on_popup = self.surface_index(self.pointer_on).is_some_and(|i| self.surfaces[i].role == Role::Popup);
        if down && !on_popup && self.close_popups(win) {
            return;
        }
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

    /// The wheel turned `clicks` (+ is down; sideways: right).
    pub fn pointer_wheel(&mut self, win: u32, clicks: i32, sideways: bool, time: u32) {
        if self.of_window(win).is_none() || self.pointer_on == 0 {
            return;
        }
        let value = wire::fixed_from_int(clicks.saturating_mul(10));
        let axis = if sideways { wl_pointer::AXIS_HORIZONTAL_SCROLL } else { wl_pointer::AXIS_VERTICAL_SCROLL };
        self.each_pointer(|c, p, v| {
            if v >= 5 {
                c.send(p, wl_pointer::EV_AXIS_SOURCE, &[Arg::Uint(wl_pointer::AXIS_SOURCE_WHEEL)]);
            }
            c.send(p, wl_pointer::EV_AXIS, &[Arg::Uint(time), Arg::Uint(axis), Arg::Fixed(value)]);
            if v >= 5 {
                c.send(p, wl_pointer::EV_FRAME, &[]);
            }
        });
    }

    /// Fingers on a touchpad scrolled by so many pixels; by none: they are
    /// lifted, and the client may go on by itself.
    pub fn pointer_glide(&mut self, win: u32, dx: i32, dy: i32, time: u32) {
        if self.of_window(win).is_none() || self.pointer_on == 0 {
            return;
        }
        let stop = dx == 0 && dy == 0;
        self.each_pointer(|c, p, v| {
            if v >= 5 {
                c.send(p, wl_pointer::EV_AXIS_SOURCE, &[Arg::Uint(wl_pointer::AXIS_SOURCE_FINGER)]);
            }
            for (d, axis) in [(dx, wl_pointer::AXIS_HORIZONTAL_SCROLL), (dy, wl_pointer::AXIS_VERTICAL_SCROLL)] {
                if d != 0 {
                    c.send(p, wl_pointer::EV_AXIS, &[Arg::Uint(time), Arg::Uint(axis), Arg::Fixed(wire::fixed_from_int(d))]);
                } else if stop && v >= 5 {
                    c.send(p, wl_pointer::EV_AXIS_STOP, &[Arg::Uint(time), Arg::Uint(axis)]);
                }
            }
            if v >= 5 {
                c.send(p, wl_pointer::EV_FRAME, &[]);
            }
        });
    }

    fn send_keymap(&mut self, keyboard: u32, host: &mut impl Host) {
        if let Some((fd, size)) = host.keymap() {
            self.send_fd(keyboard, wl_keyboard::EV_KEYMAP, &[Arg::Uint(wl_keyboard::KEYMAP_FORMAT_XKB_V1), Arg::Fd(0), Arg::Uint(size)], fd);
        }
    }

    /// The user chose another layout: every keyboard gets its keymap. (Not
    /// when the client reads nothing: it would be cut off for that.)
    pub fn new_keymap(&mut self, host: &mut impl Host) {
        for k in self.keyboards.into_iter().filter(|k| *k != 0) {
            if self.noutfd < MAX_FDS {
                self.send_keymap(k, host);
            }
        }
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
        for p in self.params.iter_mut() {
            if p.mem.is_mem() {
                host.release(p.mem);
            }
            *p = Params::default();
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
