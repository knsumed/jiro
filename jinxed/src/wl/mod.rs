//! Wayland, the protocol Linux programs use to draw windows.
//!
//! The compositor is in jinxed (`compositor.rs` there). This module is its
//! base, with no hardware and no memory allocation, tested on the host:
//! - `proto`: every interface, request, event and enum, built at compile
//!   time from the official protocol files in `jinxed/protocols/`;
//! - `wire`: reading requests and writing events in the wire format;
//! - `objects`: the objects one client has created;
//! - `server`: the compositor's side of one client (requests, events,
//!   surfaces, pools, windows), with jinxed behind a trait;
//! - `keys`: keyboard scancodes to the Linux key codes clients get.

pub mod keys;
pub mod objects;
pub mod proto;
pub mod server;
pub mod wire;

#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod tests;
