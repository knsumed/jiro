//! AML's values and the memory they live in: strings, buffers and packages
//! are blocks of two pools (bytes, and values), known by number. What no
//! one can reach any more is swept away between two steps of a method, and
//! the rest slides together, so a method may loop for long in little room.

use core::cell::Cell;

use super::Error;

pub const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Val {
    None,
    Int(u64),
    /// Blocks of bytes.
    Str(u32),
    Buf(u32),
    /// A block of values.
    Pkg(u32),
    /// Bits of a region: `list` holds what its `Field` says (`field::LIST`).
    Field { access: u8, list: u32, at: u32, len: u32 },
    /// Bits of a buffer; `long`: read as a buffer however few they are.
    Bits { long: bool, buf: u32, at: u32, len: u32 },
    /// A block of values (`field::REGION`).
    Region(u32),
    /// Its code, and its flags (0-2: how many arguments).
    Method { flags: u8, at: u32, len: u32 },
    /// `\_OSI`, which jinxed answers itself.
    Osi,
    Device,
    Cpu,
    Power,
    Zone,
    Mutex,
    /// How many signals wait.
    Event(u32),
    /// References: another node for this one (`Alias`), a node with its
    /// generation, a local or an argument (the frame's serial, the slot), a
    /// place in a buffer, a string or a package.
    Alias(u32, u32),
    Node(u32, u32),
    Slot(u32, u8),
    Byte(u32, u32),
    Cell(u32, u32),
    /// A name in the code not looked up yet, and the scope it is in.
    Name(u32, u32),
    Debug,
}

impl Val {
    pub fn is_ref(self) -> bool {
        matches!(self, Val::Node(..) | Val::Slot(..) | Val::Byte(..) | Val::Cell(..) | Val::Name(..))
    }
}

#[derive(Clone, Copy)]
pub struct Block {
    at: u32,
    len: u32,
    /// The one after it in its pool, or in the list of free ones.
    next: u32,
    /// 0: not reached; else 2 + the next block whose values are still to be
    /// looked at (1: none).
    mark: u32,
}

impl Block {
    pub const FREE: Block = Block { at: 0, len: 0, next: NONE, mark: 0 };
}

/// Blocks one after the other, in the order they were made.
pub struct Pool<'a, T> {
    mem: &'a mut [T],
    top: usize,
    first: u32,
    last: u32,
}

impl<'a, T: Copy> Pool<'a, T> {
    pub fn new(mem: &'a mut [T]) -> Self {
        Pool { mem, top: 0, first: NONE, last: NONE }
    }

    fn of(&self, b: Block) -> &[T] {
        self.mem.get(b.at as usize..b.at as usize + b.len as usize).unwrap_or(&[])
    }

    fn of_mut(&mut self, b: Block) -> &mut [T] {
        self.mem.get_mut(b.at as usize..b.at as usize + b.len as usize).unwrap_or(&mut [])
    }

    /// Room for `len` more, as block `id`.
    fn take(&mut self, blocks: &mut [Block], id: u32, len: usize, fill: T) -> Result<(), Error> {
        let end = self.top.checked_add(len).filter(|&e| e <= self.mem.len()).ok_or(Error::Memory)?;
        self.mem[self.top..end].fill(fill);
        blocks[id as usize] = Block { at: self.top as u32, len: len as u32, next: NONE, mark: 0 };
        self.top = end;
        match self.last {
            NONE => self.first = id,
            last => blocks[last as usize].next = id,
        }
        self.last = id;
        Ok(())
    }

    /// Gives back the blocks no one reached, and closes the gaps. How many
    /// blocks are left.
    fn sweep(&mut self, blocks: &mut [Block], free: &mut u32) -> usize {
        let mut id = self.first;
        let mut left = 0;
        (self.first, self.last, self.top) = (NONE, NONE, 0);
        while id != NONE {
            let b = blocks[id as usize];
            if b.mark == 0 {
                blocks[id as usize].next = *free;
                *free = id;
            } else {
                let (at, len) = (b.at as usize, b.len as usize);
                self.mem.copy_within(at..at + len, self.top);
                blocks[id as usize] = Block { at: self.top as u32, len: b.len, next: NONE, mark: 0 };
                self.top += len;
                match self.last {
                    NONE => self.first = id,
                    last => blocks[last as usize].next = id,
                }
                self.last = id;
                left += 1;
            }
            id = b.next;
        }
        left
    }
}

pub struct Mem<'a> {
    blocks: &'a mut [Block],
    free: u32,
    used: usize,
    bytes: Pool<'a, u8>,
    cells: Pool<'a, Val>,
    /// Blocks whose values are still to be marked (as `Block::mark`).
    todo: u32,
    /// A sweep is due past these: blocks, bytes, values.
    due: (usize, usize, usize),
    /// Bytes and values made since it was last read: what blocks cost.
    pub work: Cell<u32>,
}

/// How deep packages may hold packages.
const DEPTH: u32 = 8;

impl<'a> Mem<'a> {
    pub fn new(blocks: &'a mut [Block], bytes: &'a mut [u8], cells: &'a mut [Val]) -> Self {
        let n = blocks.len();
        for (i, b) in blocks.iter_mut().enumerate() {
            b.next = if i + 1 < n { i as u32 + 1 } else { NONE };
        }
        let free = if n == 0 { NONE } else { 0 };
        let mut m = Mem { blocks, free, used: 0, bytes: Pool::new(bytes), cells: Pool::new(cells), todo: 1, due: (0, 0, 0), work: Cell::new(0) };
        m.plan();
        m
    }

    /// The next sweep comes when half of what is free now is used.
    fn plan(&mut self) {
        let half = |used: usize, all: usize| used + (all - used) / 2;
        self.due = (half(self.used, self.blocks.len()), half(self.bytes.top, self.bytes.mem.len()), half(self.cells.top, self.cells.mem.len()));
    }

    pub fn wants_sweep(&self) -> bool {
        self.used > self.due.0 || self.bytes.top > self.due.1 || self.cells.top > self.due.2
    }

    /// What a sweep costs, in steps.
    pub fn sweep_cost(&self) -> u32 {
        (self.blocks.len() / 32) as u32
    }

    /// A free block, for `len` of its pool's.
    fn take(&mut self, len: usize) -> Result<u32, Error> {
        self.work.set(self.work.get().saturating_add(len as u32));
        let id = self.free;
        let next = self.blocks.get(id as usize).ok_or(Error::Memory)?.next;
        self.free = next;
        self.used += 1;
        Ok(id)
    }

    fn give_back(&mut self, id: u32) {
        self.blocks[id as usize].next = self.free;
        self.free = id;
        self.used -= 1;
    }

    /// `len` zeros.
    pub fn new_bytes(&mut self, len: usize) -> Result<u32, Error> {
        let id = self.take(len)?;
        let r = self.bytes.take(self.blocks, id, len, 0);
        if r.is_err() {
            self.give_back(id);
        }
        r.map(|()| id)
    }

    pub fn new_cells(&mut self, len: usize) -> Result<u32, Error> {
        let id = self.take(len)?;
        let r = self.cells.take(self.blocks, id, len, Val::None);
        if r.is_err() {
            self.give_back(id);
        }
        r.map(|()| id)
    }

    pub fn bytes_of(&mut self, from: &[u8]) -> Result<u32, Error> {
        let id = self.new_bytes(from.len())?;
        self.bytes_mut(id).copy_from_slice(from);
        Ok(id)
    }

    fn block(&self, id: u32) -> Block {
        self.blocks.get(id as usize).copied().unwrap_or(Block::FREE)
    }

    pub fn len(&self, id: u32) -> usize {
        self.block(id).len as usize
    }

    pub fn bytes(&self, id: u32) -> &[u8] {
        self.bytes.of(self.block(id))
    }

    pub fn bytes_mut(&mut self, id: u32) -> &mut [u8] {
        let b = self.block(id);
        self.bytes.of_mut(b)
    }

    pub fn cells(&self, id: u32) -> &[Val] {
        self.cells.of(self.block(id))
    }

    pub fn cells_mut(&mut self, id: u32) -> &mut [Val] {
        let b = self.block(id);
        self.cells.of_mut(b)
    }

    /// Only the first `len` bytes (or values) of a block.
    pub fn cut(&mut self, id: u32, len: usize) {
        let b = &mut self.blocks[id as usize];
        b.len = b.len.min(len as u32);
    }

    /// The bytes of `from`, then those of `more`, in a new block.
    pub fn join(&mut self, from: u32, more: u32) -> Result<u32, Error> {
        let (a, b) = (self.block(from), self.block(more));
        let id = self.new_bytes(a.len as usize + b.len as usize)?;
        let to = self.block(id).at as usize;
        for (part, at) in [(a, to), (b, to + a.len as usize)] {
            self.bytes.mem.copy_within(part.at as usize..(part.at + part.len) as usize, at);
        }
        Ok(id)
    }

    /// `v` with strings, buffers and packages of its own.
    pub fn copy(&mut self, v: Val) -> Result<Val, Error> {
        self.copy_to(v, DEPTH)
    }

    fn copy_to(&mut self, v: Val, depth: u32) -> Result<Val, Error> {
        let bytes = |m: &mut Self, id: u32| -> Result<u32, Error> {
            let from = m.block(id);
            let to = m.new_bytes(from.len as usize)?;
            let at = m.block(to).at as usize;
            m.bytes.mem.copy_within(from.at as usize..(from.at + from.len) as usize, at);
            Ok(to)
        };
        Ok(match v {
            Val::Str(id) => Val::Str(bytes(self, id)?),
            Val::Buf(id) => Val::Buf(bytes(self, id)?),
            Val::Pkg(id) => {
                let depth = depth.checked_sub(1).ok_or(Error::Deep)?;
                let to = self.new_cells(self.len(id))?;
                for i in 0..self.len(id) {
                    let c = self.copy_to(self.cells(id)[i], depth)?;
                    self.cells_mut(to)[i] = c;
                }
                Val::Pkg(to)
            }
            v => v,
        })
    }

    /// `v` is still in use.
    pub fn mark(&mut self, v: Val) {
        let (id, values) = match v {
            Val::Str(b) | Val::Buf(b) | Val::Byte(b, _) | Val::Bits { buf: b, .. } => (b, false),
            Val::Pkg(b) | Val::Region(b) | Val::Cell(b, _) | Val::Field { list: b, .. } => (b, true),
            _ => return,
        };
        let Some(b) = self.blocks.get_mut(id as usize).filter(|b| b.mark == 0) else { return };
        if values {
            b.mark = self.todo;
            self.todo = 2 + id;
        } else {
            b.mark = 1;
        }
    }

    /// After every root was marked: what they lead to, then the rest goes.
    pub fn sweep(&mut self) {
        while self.todo > 1 {
            let id = self.todo - 2;
            self.todo = self.blocks[id as usize].mark;
            for i in 0..self.len(id) {
                self.mark(self.cells(id)[i]);
            }
        }
        self.used = self.bytes.sweep(self.blocks, &mut self.free) + self.cells.sweep(self.blocks, &mut self.free);
        self.plan();
    }
}
