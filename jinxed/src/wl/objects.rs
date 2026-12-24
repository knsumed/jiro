//! The objects one Wayland client has, by id.
//!
//! The client picks the ids of the objects it creates, small numbers it
//! reuses (libwayland takes the lowest free one); objects the server
//! creates get ids from `SERVER_BASE` up. The table is about 17 KiB and
//! all zero bytes is a valid empty table, so jinxed keeps it in zeroed
//! frames rather than building one on its stack.

use super::proto;

/// Client ids go from 1 to `MAX_CLIENT_IDS - 1`.
pub const MAX_CLIENT_IDS: usize = 2048;
pub const MAX_SERVER_IDS: usize = 64;
pub const SERVER_BASE: u32 = 0xFF00_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object {
    /// Index in `proto::INTERFACES`.
    pub iface: u16,
    /// The version the client bound (kept as at most 65535).
    pub version: u32,
    /// Free for the compositor (an index into its own tables).
    pub data: u32,
}

/// One slot; all zero is empty.
#[derive(Clone, Copy)]
struct Entry {
    /// `iface + 1`, 0 when free.
    iface: u16,
    version: u16,
    data: u32,
}

impl Entry {
    fn get(&self) -> Option<Object> {
        let iface = self.iface.checked_sub(1)?;
        Some(Object { iface, version: self.version as u32, data: self.data })
    }

    fn of(o: Object) -> Option<Entry> {
        let iface = o.iface.checked_add(1)?;
        Some(Entry { iface, version: o.version.min(u16::MAX as u32) as u16, data: o.data })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjError {
    /// 0, too high, or in the server's range; or an `iface` of 65535.
    BadId,
    /// The id is in use.
    Taken,
    /// No room. `insert` never says it (every client id has its slot);
    /// `insert_server` gives None instead, which callers may report as this.
    Full,
}

pub struct Objects {
    /// By id; slot 0 is never used.
    client: [Entry; MAX_CLIENT_IDS],
    /// Id `SERVER_BASE + i` is `server[i]`.
    server: [Entry; MAX_SERVER_IDS],
    n: u32,
}

impl Objects {
    /// Empties the table, then adds the `wl_display`, id 1.
    pub fn reset(&mut self) {
        self.client.fill(Entry { iface: 0, version: 0, data: 0 });
        self.server.fill(Entry { iface: 0, version: 0, data: 0 });
        self.n = 0;
        let display = Object { iface: proto::wl_display::ID, version: 1, data: 0 };
        let _ = self.insert(1, display);
    }

    fn slot(&self, id: u32) -> Option<&Entry> {
        if id >= SERVER_BASE {
            self.server.get((id - SERVER_BASE) as usize)
        } else if id != 0 {
            self.client.get(id as usize)
        } else {
            None
        }
    }

    fn slot_mut(&mut self, id: u32) -> Option<&mut Entry> {
        if id >= SERVER_BASE {
            self.server.get_mut((id - SERVER_BASE) as usize)
        } else if id != 0 {
            self.client.get_mut(id as usize)
        } else {
            None
        }
    }

    pub fn get(&self, id: u32) -> Option<Object> {
        self.slot(id)?.get()
    }

    /// Sets an object's `data`; false if there is no such object.
    pub fn set_data(&mut self, id: u32, data: u32) -> bool {
        match self.slot_mut(id) {
            Some(e) if e.iface != 0 => {
                e.data = data;
                true
            }
            _ => false,
        }
    }

    /// Adds an object the client created.
    pub fn insert(&mut self, id: u32, o: Object) -> Result<(), ObjError> {
        if id == 0 || id as usize >= MAX_CLIENT_IDS {
            return Err(ObjError::BadId);
        }
        let e = Entry::of(o).ok_or(ObjError::BadId)?;
        let slot = &mut self.client[id as usize];
        if slot.iface != 0 {
            return Err(ObjError::Taken);
        }
        *slot = e;
        self.n += 1;
        Ok(())
    }

    /// Adds an object the server created, at the lowest free server id.
    pub fn insert_server(&mut self, o: Object) -> Option<u32> {
        let e = Entry::of(o)?;
        let i = self.server.iter().position(|s| s.iface == 0)?;
        self.server[i] = e;
        self.n += 1;
        Some(SERVER_BASE + i as u32)
    }

    pub fn remove(&mut self, id: u32) -> Option<Object> {
        let e = self.slot_mut(id)?;
        let o = e.get()?;
        *e = Entry { iface: 0, version: 0, data: 0 };
        self.n -= 1;
        Some(o)
    }

    /// Every object, client ids first, by id.
    pub fn iter(&self) -> impl Iterator<Item = (u32, Object)> + '_ {
        let client = self.client.iter().enumerate().filter_map(|(i, e)| Some((i as u32, e.get()?)));
        let server = self.server.iter().enumerate().filter_map(|(i, e)| Some((SERVER_BASE + i as u32, e.get()?)));
        client.chain(server)
    }

    pub fn count(&self) -> usize {
        self.n as usize
    }
}
