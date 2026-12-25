use super::objects::{ObjError, Object, Objects, MAX_CLIENT_IDS, MAX_SERVER_IDS, SERVER_BASE};
use super::proto::{self, *};
use super::wire::{self, Arg, WireError, HEADER, MAX_ARGS};

// ---- tables -------------------------------------------------------------

fn iface(id: u16) -> &'static Interface {
    &INTERFACES[id as usize]
}

#[test]
fn find_by_name() {
    assert_eq!(find(b"wl_display"), Some(wl_display::ID));
    assert_eq!(find(b"xdg_toplevel"), Some(xdg_toplevel::ID));
    assert_eq!(find(b"zxdg_toplevel_decoration_v1"), Some(zxdg_toplevel_decoration_v1::ID));
    assert_eq!(find(b"wl_nothing"), None);
    assert_eq!(find(b""), None);
    // wayland.xml is read first.
    assert_eq!(wl_display::ID, 0);
    for (i, f) in INTERFACES.iter().enumerate() {
        assert_eq!(find(f.name.as_bytes()), Some(i as u16));
    }
}

#[test]
fn every_file_is_in() {
    assert_eq!(INTERFACES.len(), 37);
    assert_eq!(iface(wp_viewport::ID).name, "wp_viewport");
    assert_eq!(iface(wl_fixes::ID).name, "wl_fixes");
    assert_eq!(iface(xdg_popup::ID).name, "xdg_popup");
    assert_eq!(iface(zxdg_decoration_manager_v1::ID).name, "zxdg_decoration_manager_v1");
}

#[test]
fn registry_bind_is_untyped() {
    let r = iface(wl_registry::ID);
    assert_eq!(r.requests[wl_registry::REQ_BIND as usize].name, "bind");
    assert_eq!(r.requests[wl_registry::REQ_BIND as usize].args, &[Ty::Uint, Ty::NewId { iface: None }]);
    let g = &r.events[wl_registry::EV_GLOBAL as usize];
    assert_eq!(g.args, &[Ty::Uint, Ty::Str { null: false }, Ty::Uint]);
}

#[test]
fn opcodes_and_args() {
    assert_eq!(wl_compositor::REQ_CREATE_SURFACE, 0);
    assert_eq!(wl_compositor::REQ_CREATE_REGION, 1);
    assert_eq!(wl_display::REQ_SYNC, 0);
    assert_eq!(wl_display::REQ_GET_REGISTRY, 1);
    assert_eq!(wl_display::EV_ERROR, 0);
    assert_eq!(wl_display::EV_DELETE_ID, 1);
    let attach = &iface(wl_surface::ID).requests[wl_surface::REQ_ATTACH as usize];
    assert_eq!(attach.name, "attach");
    assert_eq!(attach.args, &[Ty::Object { iface: Some(wl_buffer::ID), null: true }, Ty::Int, Ty::Int]);
    assert_eq!(xdg_toplevel::REQ_MOVE, 5);
    assert_eq!(wl_keyboard::EV_KEYMAP, 0);
    let keymap = &iface(wl_keyboard::ID).events[wl_keyboard::EV_KEYMAP as usize];
    assert_eq!(keymap.args, &[Ty::Uint, Ty::Fd, Ty::Uint]);
    let sync = &iface(wl_display::ID).requests[wl_display::REQ_SYNC as usize];
    assert_eq!(sync.args, &[Ty::NewId { iface: Some(wl_callback::ID) }]);
    let set_title = &iface(xdg_toplevel::ID).requests[xdg_toplevel::REQ_SET_TITLE as usize];
    assert_eq!(set_title.args, &[Ty::Str { null: false }]);
    let set_parent = &iface(xdg_toplevel::ID).requests[xdg_toplevel::REQ_SET_PARENT as usize];
    assert_eq!(set_parent.args, &[Ty::Object { iface: Some(xdg_toplevel::ID), null: true }]);
}

#[test]
fn versions_since_destructors() {
    assert_eq!(wl_display::VERSION, 1);
    assert_eq!(wl_compositor::VERSION, 7);
    assert_eq!(wl_seat::VERSION, 11);
    assert_eq!(xdg_wm_base::VERSION, 7);
    assert_eq!(zxdg_decoration_manager_v1::VERSION, 2);
    assert_eq!(iface(xdg_wm_base::ID).version, xdg_wm_base::VERSION);
    let t = iface(xdg_toplevel::ID);
    assert!(t.requests[xdg_toplevel::REQ_DESTROY as usize].destructor);
    assert!(!t.requests[xdg_toplevel::REQ_MOVE as usize].destructor);
    let s = iface(wl_surface::ID);
    assert_eq!(s.requests[wl_surface::REQ_ATTACH as usize].since, 1);
    assert_eq!(s.requests[wl_surface::REQ_OFFSET as usize].since, 5);
    assert_eq!(t.events[xdg_toplevel::EV_WM_CAPABILITIES as usize].since, 5);
}

#[test]
fn enums() {
    assert_eq!(wl_shm::FORMAT_ARGB8888, 0);
    assert_eq!(wl_shm::FORMAT_XRGB8888, 1);
    assert_eq!(wl_shm::FORMAT_C8, 0x2020_3843);
    assert_eq!(xdg_toplevel::STATE_ACTIVATED, 4);
    assert_eq!(wl_display::ERROR_INVALID_OBJECT, 0);
    assert_eq!(wl_display::ERROR_NO_MEMORY, 2);
    assert_eq!(wl_output::TRANSFORM_90, 1);
    assert_eq!(wl_output::TRANSFORM_FLIPPED_270, 7);
    assert_eq!(wl_seat::CAPABILITY_KEYBOARD, 2);
    assert_eq!(zxdg_toplevel_decoration_v1::MODE_SERVER_SIDE, 2);
}

#[test]
fn cross_file_reference() {
    let get = &iface(xdg_wm_base::ID).requests[xdg_wm_base::REQ_GET_XDG_SURFACE as usize];
    assert_eq!(get.args, &[Ty::NewId { iface: Some(xdg_surface::ID) }, Ty::Object { iface: Some(wl_surface::ID), null: false }]);
    let deco = &iface(zxdg_decoration_manager_v1::ID).requests[zxdg_decoration_manager_v1::REQ_GET_TOPLEVEL_DECORATION as usize];
    assert_eq!(
        deco.args,
        &[Ty::NewId { iface: Some(zxdg_toplevel_decoration_v1::ID) }, Ty::Object { iface: Some(xdg_toplevel::ID), null: false }]
    );
}

#[test]
fn every_reference_is_in_range() {
    let n = INTERFACES.len() as u16;
    for i in INTERFACES {
        for m in i.requests.iter().chain(i.events) {
            assert!(m.since >= 1 && m.since <= i.version, "{}.{}", i.name, m.name);
            for t in m.args {
                if let Ty::Object { iface: Some(x), .. } | Ty::NewId { iface: Some(x) } = t {
                    assert!(*x < n);
                }
            }
        }
    }
}

// ---- wire ---------------------------------------------------------------

#[test]
fn header_reads() {
    let b = [1, 0, 0, 0, 1, 0, 12, 0, 2, 0, 0, 0];
    assert_eq!(wire::header(&b), Some(wire::Header { object: 1, opcode: 1, size: 12 }));
    assert_eq!(wire::header(&b[..7]), None);
    // A bad size still reads; the caller rejects it.
    let odd = [5, 0, 0, 0, 3, 0, 6, 0];
    assert_eq!(wire::header(&odd), Some(wire::Header { object: 5, opcode: 3, size: 6 }));
}

#[test]
fn captured_get_registry() {
    // wl_display.get_registry(2), as libwayland sends it.
    let b = [0x01, 0, 0, 0, 0x01, 0, 0x0c, 0, 0x02, 0, 0, 0];
    let h = wire::header(&b).unwrap();
    assert_eq!((h.object, h.opcode, h.size), (1, wl_display::REQ_GET_REGISTRY, 12));
    let m = &iface(wl_display::ID).requests[h.opcode as usize];
    let a = wire::decode(&b[HEADER..h.size], m.args, 0).unwrap();
    assert_eq!(a.as_slice(), &[Arg::NewId(2)]);
    assert_eq!(a.new_id(0), Some(2));
    assert_eq!(a.fds, 0);
    let mut out = [0u8; 64];
    assert_eq!(wire::encode(&mut out, 1, 1, &[Arg::NewId(2)]), Some(12));
    assert_eq!(&out[..12], &b);
}

fn round_trip(tys: &[Ty], args: &[Arg], fds: usize) {
    let mut out = [0u8; 4096];
    let n = wire::encode(&mut out, 7, 3, args).unwrap();
    assert_eq!(n % 4, 0);
    let h = wire::header(&out).unwrap();
    assert_eq!((h.object, h.opcode, h.size), (7, 3, n));
    let a = wire::decode(&out[HEADER..n], tys, fds).unwrap();
    assert_eq!(a.as_slice(), args);
}

#[test]
fn round_trip_every_type() {
    let tys = [
        Ty::Int,
        Ty::Uint,
        Ty::Fixed,
        Ty::Str { null: false },
        Ty::Object { iface: None, null: false },
        Ty::NewId { iface: Some(3) },
        Ty::Array,
        Ty::Fd,
        Ty::Fd,
    ];
    let args = [
        Arg::Int(-5),
        Arg::Uint(0xDEAD_BEEF),
        Arg::Fixed(wire::fixed_from_int(-3)),
        Arg::Str(Some(b"hello")),
        Arg::Object(9),
        Arg::NewId(10),
        Arg::Array(&[1, 2, 3, 4, 5]),
        Arg::Fd(0),
        Arg::Fd(1),
    ];
    round_trip(&tys, &args, 2);
    assert_eq!(wire::fixed_from_int(-3), -768);
}

#[test]
fn round_trip_string_lengths() {
    // Every padding case: 1 to 4 bytes of text plus NUL, and empty text.
    for s in [&b""[..], b"a", b"ab", b"abc", b"abcd", b"abcde"] {
        round_trip(&[Ty::Str { null: false }], &[Arg::Str(Some(s))], 0);
        round_trip(&[Ty::Array], &[Arg::Array(s)], 0);
    }
    let mut out = [0u8; 64];
    let n = wire::encode(&mut out, 1, 0, &[Arg::Str(Some(b"abc"))]).unwrap();
    assert_eq!(n, 16);
    assert_eq!(&out[8..16], &[4, 0, 0, 0, b'a', b'b', b'c', 0]);
    let n = wire::encode(&mut out, 1, 0, &[Arg::Str(Some(b""))]).unwrap();
    assert_eq!(&out[8..n], &[1, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn nullable() {
    round_trip(&[Ty::Str { null: true }, Ty::Object { iface: Some(1), null: true }], &[Arg::Str(None), Arg::Object(0)], 0);
    let mut out = [0u8; 64];
    let n = wire::encode(&mut out, 1, 0, &[Arg::Str(None)]).unwrap();
    assert_eq!(n, 12);
    assert_eq!(&out[8..12], &[0; 4]);
    let body = &out[HEADER..n];
    assert_eq!(wire::decode(body, &[Ty::Str { null: false }], 0), Err(WireError::Bad));
    assert_eq!(wire::decode(body, &[Ty::Object { iface: None, null: false }], 0), Err(WireError::Bad));
    assert_eq!(wire::decode(body, &[Ty::NewId { iface: Some(0) }], 0), Err(WireError::Bad));
}

#[test]
fn untyped_new_id() {
    // wl_registry.bind(name 3, "wl_compositor" v4, id 5)
    let tys = iface(wl_registry::ID).requests[wl_registry::REQ_BIND as usize].args;
    let mut out = [0u8; 128];
    let n = wire::encode(&mut out, 2, 0, &[Arg::Uint(3), Arg::Str(Some(b"wl_compositor")), Arg::Uint(4), Arg::NewId(5)]).unwrap();
    assert_eq!(n, 8 + 4 + 4 + 16 + 4 + 4);
    let a = wire::decode(&out[HEADER..n], tys, 0).unwrap();
    assert_eq!(a.n, 4);
    assert_eq!(a.uint(0), Some(3));
    assert_eq!(a.str(1), Some(Some(&b"wl_compositor"[..])));
    assert_eq!(a.uint(2), Some(4));
    assert_eq!(a.new_id(3), Some(5));
    assert_eq!(a.get(4), None);
    assert_eq!(a.uint(1), None);
    // The interface name may not be null.
    let n = wire::encode(&mut out, 2, 0, &[Arg::Uint(3), Arg::Str(None), Arg::Uint(4), Arg::NewId(5)]).unwrap();
    assert_eq!(wire::decode(&out[HEADER..n], tys, 0), Err(WireError::Bad));
}

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn bad_messages() {
    let s = [Ty::Str { null: false }];
    // Truncated: missing word, string longer than the body, short array.
    assert_eq!(wire::decode(&[1, 0], &[Ty::Uint], 0), Err(WireError::Bad));
    assert_eq!(wire::decode(&[], &[Ty::Int], 0), Err(WireError::Bad));
    assert_eq!(wire::decode(&words(&[9, 0x6161_6161]), &s, 0), Err(WireError::Bad));
    assert_eq!(wire::decode(&words(&[5, 0]), &[Ty::Array], 0), Err(WireError::Bad));
    // Missing padding after the text.
    let mut b = words(&[2]);
    b.extend_from_slice(b"a\0");
    assert_eq!(wire::decode(&b, &s, 0), Err(WireError::Bad));
    // Huge lengths do not overflow.
    assert_eq!(wire::decode(&words(&[u32::MAX]), &s, 0), Err(WireError::Bad));
    assert_eq!(wire::decode(&words(&[u32::MAX - 1]), &[Ty::Array], 0), Err(WireError::Bad));
    // Trailing bytes.
    assert_eq!(wire::decode(&words(&[1, 2]), &[Ty::Uint], 0), Err(WireError::Bad));
    assert_eq!(wire::decode(&words(&[1]), &[], 0), Err(WireError::Bad));
    // No NUL at the end; a NUL inside.
    let mut b = words(&[4]);
    b.extend_from_slice(b"abcd");
    assert_eq!(wire::decode(&b, &s, 0), Err(WireError::Bad));
    let mut b = words(&[4]);
    b.extend_from_slice(b"a\0c\0");
    assert_eq!(wire::decode(&b, &s, 0), Err(WireError::Bad));
    // new_id 0.
    assert_eq!(wire::decode(&words(&[0]), &[Ty::NewId { iface: Some(1) }], 0), Err(WireError::Bad));
    // Too many args.
    let many = [Ty::Uint; MAX_ARGS + 1];
    assert_eq!(wire::decode(&words(&[7; MAX_ARGS + 1]), &many, 0), Err(WireError::Bad));
    let max = [Ty::Uint; MAX_ARGS];
    assert_eq!(wire::decode(&words(&[7; MAX_ARGS]), &max, 0).unwrap().n, MAX_ARGS);
}

#[test]
fn missing_fds() {
    let tys = [Ty::Fd, Ty::Uint, Ty::Fd];
    assert_eq!(wire::decode(&words(&[1]), &tys, 1), Err(WireError::NoFd));
    let body = words(&[1]);
    let a = wire::decode(&body, &tys, 3).unwrap();
    assert_eq!(a.as_slice(), &[Arg::Fd(0), Arg::Uint(1), Arg::Fd(1)]);
    assert_eq!(a.fds, 2);
    assert_eq!(a.fd(2), Some(1));
}

#[test]
fn encode_limits() {
    let mut small = [0u8; 11];
    assert_eq!(wire::encode(&mut small, 1, 0, &[Arg::Uint(1)]), None);
    let mut exact = [0u8; 12];
    assert_eq!(wire::encode(&mut exact, 1, 0, &[Arg::Uint(1)]), Some(12));
    let mut big = [0u8; 8192];
    let data = [0u8; 4096];
    // 8 header + 4 length + 4084 = 4096: fits; one more padded word does not.
    assert_eq!(wire::encode(&mut big, 1, 0, &[Arg::Array(&data[..4084])]), Some(4096));
    assert_eq!(wire::encode(&mut big, 1, 0, &[Arg::Array(&data[..4085])]), None);
    // An fd adds no bytes.
    assert_eq!(wire::encode(&mut exact, 1, 0, &[Arg::Fd(0), Arg::Uint(1)]), Some(12));
    // The size lands in the high half of the second word.
    let n = wire::encode(&mut big, 3, 0x0102, &[Arg::Array(&data[..4084])]).unwrap();
    assert_eq!(wire::header(&big[..n]), Some(wire::Header { object: 3, opcode: 0x0102, size: 4096 }));
}

// ---- objects ------------------------------------------------------------

/// A table in zeroed memory, the way jinxed gets one.
fn zeroed() -> Box<Objects> {
    let layout = std::alloc::Layout::new::<Objects>();
    // SAFETY: all zero bytes is a valid Objects (checked below).
    unsafe { Box::from_raw(std::alloc::alloc_zeroed(layout) as *mut Objects) }
}

fn obj(iface: u16, version: u32, data: u32) -> Object {
    Object { iface, version, data }
}

#[test]
fn objects_size_and_zeroed() {
    assert!(core::mem::size_of::<Objects>() <= 20 * 1024, "{}", core::mem::size_of::<Objects>());
    let o = zeroed();
    assert_eq!(o.count(), 0);
    assert_eq!(o.iter().count(), 0);
    assert_eq!(o.get(0), None);
    assert_eq!(o.get(1), None);
    assert_eq!(o.get(SERVER_BASE), None);
}

#[test]
fn objects_reset() {
    let mut o = zeroed();
    o.insert(5, obj(3, 1, 0)).unwrap();
    o.reset();
    assert_eq!(o.get(1), Some(obj(wl_display::ID, 1, 0)));
    assert_eq!(o.get(5), None);
    assert_eq!(o.count(), 1);
    assert_eq!(o.iter().collect::<Vec<_>>(), vec![(1, obj(wl_display::ID, 1, 0))]);
}

#[test]
fn objects_insert_remove() {
    let mut o = zeroed();
    o.reset();
    let surface = obj(wl_surface::ID, 6, 42);
    assert_eq!(o.insert(3, surface), Ok(()));
    assert_eq!(o.insert(3, obj(wl_region::ID, 1, 0)), Err(ObjError::Taken));
    assert_eq!(o.insert(1, surface), Err(ObjError::Taken));
    assert_eq!(o.get(3), Some(surface));
    assert_eq!(o.count(), 2);
    assert!(o.set_data(3, 7));
    assert_eq!(o.get(3).unwrap().data, 7);
    assert!(!o.set_data(4, 7));
    assert!(!o.set_data(0, 7));
    assert_eq!(o.remove(3), Some(obj(wl_surface::ID, 6, 7)));
    assert_eq!(o.remove(3), None);
    assert_eq!(o.get(3), None);
    assert_eq!(o.count(), 1);
    // The id may be used again.
    assert_eq!(o.insert(3, surface), Ok(()));
    // Highest id and iface 0 both work.
    let last = MAX_CLIENT_IDS as u32 - 1;
    assert_eq!(o.insert(last, obj(0, 1, 0)), Ok(()));
    assert_eq!(o.get(last), Some(obj(0, 1, 0)));
    assert_eq!(o.remove(0), None);
    assert_eq!(o.remove(12345), None);
}

#[test]
fn objects_bad_ids() {
    let mut o = zeroed();
    o.reset();
    let x = obj(wl_surface::ID, 1, 0);
    assert_eq!(o.insert(0, x), Err(ObjError::BadId));
    assert_eq!(o.insert(MAX_CLIENT_IDS as u32, x), Err(ObjError::BadId));
    assert_eq!(o.insert(SERVER_BASE, x), Err(ObjError::BadId));
    assert_eq!(o.insert(u32::MAX, x), Err(ObjError::BadId));
    assert_eq!(o.insert(2, obj(u16::MAX, 1, 0)), Err(ObjError::BadId));
    assert_eq!(o.get(MAX_CLIENT_IDS as u32), None);
    assert_eq!(o.get(SERVER_BASE + MAX_SERVER_IDS as u32), None);
    assert_eq!(o.count(), 1);
    // Versions are kept up to 65535.
    o.insert(2, obj(1, 70_000, 0)).unwrap();
    assert_eq!(o.get(2).unwrap().version, 65535);
}

#[test]
fn objects_server_ids() {
    let mut o = zeroed();
    o.reset();
    let cb = obj(wl_callback::ID, 1, 0);
    for i in 0..MAX_SERVER_IDS as u32 {
        assert_eq!(o.insert_server(cb), Some(SERVER_BASE + i));
    }
    // Full.
    assert_eq!(o.insert_server(cb), None);
    assert_eq!(o.count(), 1 + MAX_SERVER_IDS);
    assert_eq!(o.remove(SERVER_BASE + 5), Some(cb));
    assert_eq!(o.insert_server(obj(wl_data_offer::ID, 3, 9)), Some(SERVER_BASE + 5));
    assert_eq!(o.get(SERVER_BASE + 5), Some(obj(wl_data_offer::ID, 3, 9)));
    // Client ids come first in iter.
    o.insert(9, cb).unwrap();
    let ids: Vec<u32> = o.iter().map(|(id, _)| id).take(3).collect();
    assert_eq!(ids, vec![1, 9, SERVER_BASE]);
    assert_eq!(o.iter().count(), o.count());
}

#[test]
fn proto_module_path() {
    // The table is reachable as wl::proto too.
    assert_eq!(proto::INTERFACES[proto::wl_surface::ID as usize].name, "wl_surface");
}
