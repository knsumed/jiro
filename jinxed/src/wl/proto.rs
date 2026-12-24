//! The Wayland protocols jinxed speaks, as tables.
//!
//! The data comes from `jinxed/protocols/*.xml`, turned into Rust by
//! `jinxed/build.rs`. Besides `INTERFACES`, each interface has a module of
//! the same name with its index (`ID`), its version, the opcode of each
//! request (`REQ_*`) and event (`EV_*`), and its enum values, e.g.
//! `wl_surface::REQ_ATTACH` or `wl_shm::FORMAT_ARGB8888`.

/// The type of one argument of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Int,
    Uint,
    /// A 24.8 fixed-point number.
    Fixed,
    /// `null`: may be absent.
    Str { null: bool },
    /// `iface`: the index in `INTERFACES` the object must be, if any.
    Object { iface: Option<u16>, null: bool },
    /// A new object. With no `iface` (only `wl_registry.bind`), the
    /// client names the interface and version on the wire.
    NewId { iface: Option<u16> },
    Array,
    /// A file descriptor, sent beside the bytes.
    Fd,
}

/// One request or event.
#[derive(Debug)]
pub struct Message {
    pub name: &'static str,
    /// The first version of the interface that has it.
    pub since: u32,
    pub args: &'static [Ty],
    /// The object is gone once this request is handled.
    pub destructor: bool,
}

/// One interface. A message's opcode is its index in `requests` or `events`.
#[derive(Debug)]
pub struct Interface {
    pub name: &'static str,
    /// The highest version jinxed knows.
    pub version: u32,
    pub requests: &'static [Message],
    pub events: &'static [Message],
}

include!(concat!(env!("OUT_DIR"), "/wl_proto.rs"));

/// The index in `INTERFACES` of the interface called `name`.
pub fn find(name: &[u8]) -> Option<u16> {
    INTERFACES.iter().position(|i| i.name.as_bytes() == name).map(|i| i as u16)
}
