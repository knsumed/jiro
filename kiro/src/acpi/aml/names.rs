//! The namespace: a tree of nodes, each with a name of four letters and a
//! value, and the names of AML code that lead to them.

use core::cell::Cell;

use super::mem::{Mem, Val, NONE};
use super::Error;

#[derive(Clone, Copy)]
pub struct Node {
    pub name: [u8; 4],
    pub parent: u32,
    pub child: u32,
    pub next: u32,
    /// Changed when the node goes: a reference to it then leads nowhere.
    pub gen: u32,
    /// The node made before it in the same call of a method.
    owned: u32,
    pub val: Val,
}

impl Node {
    pub const FREE: Node = Node { name: [0; 4], parent: NONE, child: NONE, next: NONE, gen: 0, owned: NONE, val: Val::None };
}

pub const ROOT: u32 = 0;

pub struct Names<'a> {
    nodes: &'a mut [Node],
    /// Never used from here on; before, the free ones are in a list.
    top: usize,
    free: u32,
    /// Nodes looked at since it was last read: what a long list costs.
    pub work: Cell<u32>,
}

/// A name in the code: where it starts from, and its parts of four letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path {
    root: bool,
    up: usize,
    segs: usize,
    pub count: usize,
    /// What follows it in the code.
    pub end: usize,
}

pub fn starts_name(b: u8) -> bool {
    matches!(b, b'A'..=b'Z' | b'_' | b'\\' | b'^' | 0x2E | 0x2F)
}

fn seg(code: &[u8], at: usize) -> Result<[u8; 4], Error> {
    let s: [u8; 4] = code.get(at..at + 4).and_then(|s| s.try_into().ok()).ok_or(Error::Code)?;
    let good = |b: &u8| matches!(b, b'A'..=b'Z' | b'_' | b'0'..=b'9');
    if s.iter().all(good) && !s[0].is_ascii_digit() { Ok(s) } else { Err(Error::Code) }
}

/// Reads the name at `at`.
pub fn path(code: &[u8], at: usize) -> Result<Path, Error> {
    let byte = |i: usize| code.get(i).copied().ok_or(Error::Code);
    let mut p = Path { root: false, up: 0, segs: at, count: 0, end: at };
    if byte(at)? == b'\\' {
        p.root = true;
        p.segs += 1;
    }
    while byte(p.segs)? == b'^' {
        p.up += 1;
        p.segs += 1;
    }
    match byte(p.segs)? {
        0 => p.segs += 1,
        0x2E => (p.count, p.segs) = (2, p.segs + 1),
        0x2F => (p.count, p.segs) = (byte(p.segs + 1)? as usize, p.segs + 2),
        _ => p.count = 1,
    }
    for i in 0..p.count {
        seg(code, p.segs + 4 * i)?;
    }
    p.end = p.segs + 4 * p.count;
    Ok(p)
}

impl<'a> Names<'a> {
    pub fn new(nodes: &'a mut [Node]) -> Self {
        nodes[0] = Node { name: *b"\\___", val: Val::Device, ..Node::FREE };
        Names { nodes, top: 1, free: NONE, work: Cell::new(0) }
    }

    pub fn get(&self, id: u32) -> &Node {
        self.nodes.get(id as usize).unwrap_or(&Node::FREE)
    }

    pub fn set(&mut self, id: u32, val: Val) {
        if let Some(n) = self.nodes.get_mut(id as usize) {
            n.val = val;
        }
    }

    /// How many were ever there at once.
    pub fn len(&self) -> usize {
        self.top
    }

    pub fn mark_all(&self, mem: &mut Mem) {
        self.nodes[..self.top].iter().for_each(|n| mem.mark(n.val));
    }

    /// `name` right under `at`, following an alias.
    pub fn child(&self, at: u32, name: &[u8; 4]) -> Option<u32> {
        let mut id = self.get(at).child;
        while id != NONE {
            let n = self.get(id);
            self.work.set(self.work.get() + 1);
            if n.name == *name {
                return match n.val {
                    Val::Alias(to, gen) => (self.get(to).gen == gen).then_some(to),
                    _ => Some(id),
                };
            }
            id = n.next;
        }
        None
    }

    /// The node after `id` when walking all that is under `top`, a node
    /// before what is under it. `into`: also what is under `id`.
    pub fn walk(&self, top: u32, id: u32, into: bool) -> Option<u32> {
        let mut n = self.get(id);
        if into && n.child != NONE {
            return Some(n.child);
        }
        let mut id = id;
        while id != top && id != NONE {
            if n.next != NONE {
                return Some(n.next);
            }
            id = n.parent;
            n = self.get(id);
        }
        None
    }

    /// Where the path starts from.
    fn base(&self, scope: u32, p: &Path) -> Result<u32, Error> {
        let mut at = if p.root { ROOT } else { scope };
        for _ in 0..p.up {
            at = self.get(at).parent;
            if at == NONE {
                return Err(Error::NotFound);
            }
        }
        Ok(at)
    }

    /// The node `p` names, seen from `scope`: a name of one part is looked
    /// for there, then in every scope above.
    pub fn find(&self, code: &[u8], scope: u32, p: &Path) -> Result<u32, Error> {
        let mut at = self.base(scope, p)?;
        if p.count == 1 && !p.root && p.up == 0 {
            let name = seg(code, p.segs)?;
            loop {
                if let Some(id) = self.child(at, &name) {
                    return Ok(id);
                }
                at = self.get(at).parent;
                if at == NONE {
                    return Err(Error::NotFound);
                }
            }
        }
        for i in 0..p.count {
            at = self.child(at, &seg(code, p.segs + 4 * i)?).ok_or(Error::NotFound)?;
        }
        Ok(at)
    }

    /// The node `p` names, made if only its last part is missing (true).
    pub fn make(&mut self, code: &[u8], scope: u32, p: &Path) -> Result<(u32, bool), Error> {
        let last = p.count.checked_sub(1).ok_or(Error::Code)?;
        let mut at = self.base(scope, p)?;
        for i in 0..last {
            at = self.child(at, &seg(code, p.segs + 4 * i)?).ok_or(Error::NotFound)?;
        }
        let name = seg(code, p.segs + 4 * last)?;
        match self.child(at, &name) {
            Some(id) => Ok((id, false)),
            None => self.add(at, name, Val::None).map(|id| (id, true)),
        }
    }

    pub fn add(&mut self, parent: u32, name: [u8; 4], val: Val) -> Result<u32, Error> {
        let id = if self.free != NONE {
            let id = self.free;
            self.free = self.nodes[id as usize].next;
            id
        } else if self.top < self.nodes.len() {
            self.top += 1;
            self.top as u32 - 1
        } else {
            return Err(Error::Memory);
        };
        let gen = self.nodes[id as usize].gen;
        // After its last brother: devices are found in the tables' order.
        self.nodes[id as usize] = Node { name, parent, gen, val, ..Node::FREE };
        let first = self.nodes[parent as usize].child;
        if first == NONE {
            self.nodes[parent as usize].child = id;
        } else {
            let mut at = first;
            while self.nodes[at as usize].next != NONE {
                at = self.nodes[at as usize].next;
            }
            self.nodes[at as usize].next = id;
        }
        Ok(id)
    }

    /// `id` belongs to a call whose nodes are listed from `list`: the list
    /// from now on.
    pub fn own(&mut self, id: u32, list: u32) -> u32 {
        self.nodes[id as usize].owned = list;
        id
    }

    /// The call ended: its nodes go, the newest first (so what is under a
    /// node before it).
    pub fn drop_owned(&mut self, mut list: u32) {
        while list != NONE {
            let id = list as usize;
            let n = self.nodes[id];
            list = n.owned;
            let up = n.parent as usize;
            if self.nodes[up].child == id as u32 {
                self.nodes[up].child = n.next;
            } else {
                let mut at = self.nodes[up].child;
                while at != NONE && self.nodes[at as usize].next != id as u32 {
                    at = self.nodes[at as usize].next;
                }
                if at != NONE {
                    self.nodes[at as usize].next = n.next;
                }
            }
            self.nodes[id] = Node { gen: n.gen.wrapping_add(1), next: self.free, ..Node::FREE };
            self.free = id as u32;
        }
    }

    /// The scope a value in this node is in: the nearest device (or the
    /// root) above it.
    pub fn device_of(&self, id: u32) -> u32 {
        let mut at = self.get(id).parent;
        while at != NONE && at != ROOT && self.get(at).val != Val::Device {
            at = self.get(at).parent;
        }
        if at == NONE { ROOT } else { at }
    }
}
