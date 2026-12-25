//! An interpreter of AML, the code in the machine's ACPI tables (ACPI
//! specification, chapters 5, 19 and 20): how jinxed reads the battery, hears
//! the lid and the power button, and turns the machine off as its maker
//! means it.
//!
//! The code is the firmware's: every name, length and place in it is
//! checked, and a call that goes on for too long is stopped. What it needs
//! (the tables, the names, the values, its stacks) is in one arena given
//! once. Nothing here calls itself with what the code nests: calls, blocks
//! and arguments not finished are on the arena's stacks, so a method can
//! also be left at any step (`run`) and gone on with later.

mod convert;
mod exec;
mod field;
pub mod mem;
pub mod names;
#[cfg(test)]
pub mod tests;

pub use mem::Val;
use mem::{Block, Mem, NONE};
use names::{Names, Node, Path, ROOT};

/// The machine, as AML reaches it.
pub trait Host {
    /// Reads `size` bytes (1, 2, 4 or 8) of memory, or writes them; `None`
    /// if there is no reaching them.
    fn memory(&mut self, at: u64, size: usize, write: Option<u64>) -> Option<u64>;
    /// The same with an I/O port (1, 2 or 4 bytes).
    fn port(&mut self, at: u16, size: usize, write: Option<u32>) -> Option<u32>;
    fn delay(&mut self, us: u32);
    /// Time, in units of 100 ns.
    fn ticks(&mut self) -> u64;
    /// Takes the lock shared with the firmware (`\_GL`), or gives it back:
    /// false if the firmware keeps it.
    fn lock(&mut self, take: bool) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not AML.
    Code,
    NotFound,
    Exists,
    /// Not a value of the kind needed.
    Type,
    Bounds,
    /// The arena is full.
    Memory,
    /// Calls or blocks in one another too deep.
    Deep,
    TooLong,
    DivideByZero,
    /// The code itself says that all is lost.
    Fatal,
    /// A region jinxed cannot reach.
    Region,
    Unsupported,
}

/// What a call came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// Its value, good until the next call.
    Done(Val),
    /// It wants to sleep that long (ms), then go on.
    Sleep(u32),
    /// It is not done yet.
    More,
    Failed(Error),
}

/// Something not finished.
#[derive(Clone, Copy, Debug)]
enum Ctl {
    /// An operation waiting for its operands: those there are on `vals`
    /// from `base`. `end`: of the package it says it is, or 0.
    Op { op: u16, base: u32, start: u32, end: u32 },
    /// A call waiting for its arguments.
    Call { node: u32, base: u32 },
    /// A package being filled: it is on `vals`, just before `base`.
    Fill { next: u32, base: u32, end: u32 },
    /// Terms, one after the other, up to `end`.
    Body { kind: Body, base: u32, end: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Body {
    Plain,
    /// The code of the `While` itself, for the next turn.
    While(u32),
    /// The scope to come back to.
    Scope(u32),
    Method,
    Table,
}

/// A method being run: 7 arguments, 8 locals.
#[derive(Clone, Copy)]
struct Frame {
    serial: u32,
    pc: u32,
    scope: u32,
    /// The nodes it made (`Names::own`).
    owned: u32,
    slots: [Val; ARGS + 8],
}

const ARGS: usize = 7;
const FRAMES: usize = 40;
const CTLS: usize = 768;
const VALS: usize = 1024;
/// Steps a call may take, and a table; microseconds it may wait in all.
const STEPS: u32 = 4_000_000;
const WAIT: u32 = 5_000_000;
/// The longest code taken, all tables together.
pub const CODE_MAX: usize = 2 << 20;
const NOTES: usize = 16;

/// Sizes of the arena's parts, for `code` bytes of AML: the tables of real
/// machines have a name every 24 bytes or more, and more bytes than values.
struct Sizes {
    nodes: usize,
    blocks: usize,
    cells: usize,
    bytes: usize,
}

impl Sizes {
    fn of(code: usize) -> Sizes {
        Sizes { nodes: code / 16 + 1024, blocks: code / 8 + 1024, cells: code / 3 + 4096, bytes: code + (256 << 10) }
    }
}

/// How many u64 `Machine::new` wants for `code` bytes of AML.
pub fn arena_words(code: usize) -> usize {
    let s = Sizes::of(code);
    let bytes = code
        + s.nodes * size_of::<Node>()
        + s.blocks * size_of::<Block>()
        + s.cells * size_of::<Val>()
        + s.bytes
        + FRAMES * size_of::<Frame>()
        + CTLS * size_of::<Ctl>()
        + VALS * size_of::<Val>();
    bytes.div_ceil(8) + 8
}

/// `n` times `fill`, from the front of `rest`.
fn carve<'a, T: Copy>(rest: &mut &'a mut [u64], n: usize, fill: T) -> &'a mut [T] {
    const { assert!(align_of::<T>() <= 8) };
    let (mine, after) = core::mem::take(rest).split_at_mut((n * size_of::<T>()).div_ceil(8));
    *rest = after;
    let at = mine.as_mut_ptr() as *mut T;
    // SAFETY: `mine` is as long as `n` of them, aligned to 8, and no one
    // else's; every one is written before it can be read.
    unsafe {
        for i in 0..n {
            at.add(i).write(fill);
        }
        core::slice::from_raw_parts_mut(at, n)
    }
}

pub struct Machine<'a> {
    /// Every table's code, one after the other.
    code: &'a mut [u8],
    code_len: usize,
    /// How much of it was run.
    loaded: usize,
    names: Names<'a>,
    mem: Mem<'a>,
    vals: &'a mut [Val],
    nv: usize,
    ctls: &'a mut [Ctl],
    nc: usize,
    frames: &'a mut [Frame],
    nf: usize,
    pc: usize,
    scope: u32,
    /// Integers have 32 bits when the first table is older than ACPI 2.
    mask: u64,
    serial: u32,
    steps: u32,
    waited: u32,
    /// A sleep asked for by the last step.
    sleep: u32,
    loading: bool,
    /// Calls jinxed itself makes in the middle of another (`now`).
    nested: u8,
    /// Fields read or written to reach another (`field`).
    through: u8,
    /// Pieces of fields since the last one read or written for itself.
    pieces: u32,
    /// How often the global lock was taken.
    locked: u32,
    /// Statements of the tables left out because something is wrong in them.
    pub skipped: u32,
    notes: [(u32, u32); NOTES],
    n_notes: usize,
    /// Why the call could not even start, for `run`.
    fault: Option<Error>,
    pub ec: Option<super::ec::Ec>,
}

impl<'a> Machine<'a> {
    /// With `arena_words(code)` words of memory for `code` bytes of tables.
    /// `None` if there is less, or more code than jinxed takes.
    pub fn new(mut arena: &'a mut [u64], code: usize) -> Option<Machine<'a>> {
        if code > CODE_MAX || arena.len() < arena_words(code) {
            return None;
        }
        let s = Sizes::of(code);
        let rest = &mut arena;
        let frame = Frame { serial: 0, pc: 0, scope: 0, owned: NONE, slots: [Val::None; ARGS + 8] };
        let mut m = Machine {
            code: carve(rest, code, 0),
            code_len: 0,
            loaded: 0,
            names: Names::new(carve(rest, s.nodes, Node::FREE)),
            mem: Mem::new(carve(rest, s.blocks, Block::FREE), carve(rest, s.bytes, 0), carve(rest, s.cells, Val::None)),
            vals: carve(rest, VALS, Val::None),
            nv: 0,
            ctls: carve(rest, CTLS, Ctl::Body { kind: Body::Plain, base: 0, end: 0 }),
            nc: 0,
            frames: carve(rest, FRAMES, frame),
            nf: 0,
            pc: 0,
            scope: ROOT,
            mask: u64::MAX,
            serial: 0,
            steps: 0,
            waited: 0,
            sleep: 0,
            loading: false,
            nested: 0,
            through: 0,
            pieces: 0,
            locked: 0,
            skipped: 0,
            notes: [(0, 0); NOTES],
            n_notes: 0,
            fault: None,
            ec: None,
        };
        for (name, val) in [
            (b"_GPE", Val::Device),
            (b"_PR_", Val::Device),
            (b"_SB_", Val::Device),
            (b"_SI_", Val::Device),
            (b"_TZ_", Val::Device),
            (b"_GL_", Val::Mutex),
            (b"_REV", Val::Int(2)),
            (b"_OSI", Val::Osi),
        ] {
            m.names.add(ROOT, *name, val).ok()?;
        }
        let os = Val::Str(m.mem.bytes_of(b"Microsoft Windows NT").ok()?);
        m.names.add(ROOT, *b"_OS_", os).ok()?;
        Some(m)
    }

    /// Takes a table (its header too), for `load`. False if there is no
    /// room.
    pub fn add(&mut self, table: &[u8]) -> bool {
        let Some(aml) = table.get(36..) else { return false };
        let Some(to) = self.code.get_mut(self.code_len..self.code_len + aml.len()) else { return false };
        to.copy_from_slice(aml);
        if self.code_len == 0 && table[8] < 2 {
            self.mask = u32::MAX as u64;
        }
        self.code_len += aml.len();
        true
    }

    /// Runs the tables added since the last time: the names they make are
    /// there afterwards, but for the parts that are wrong. False if it did
    /// not get to their end.
    pub fn load(&mut self, h: &mut impl Host) -> bool {
        self.clear(h);
        self.pc = core::mem::replace(&mut self.loaded, self.code_len);
        self.loading = true;
        let mut r = self.begin(Ctl::Body { kind: Body::Table, base: 0, end: self.code_len as u32 });
        while r.is_ok() && self.nc > 0 {
            if let Err(e) = self.step(h) {
                self.skipped += 1;
                if e == Error::TooLong || !self.recover() {
                    r = Err(e);
                }
            }
            h.delay(core::mem::take(&mut self.sleep) * 1000);
        }
        self.loading = false;
        self.clear(h);
        r.is_ok()
    }

    /// Something in a table is wrong: goes on after the statement it is in,
    /// if its end is known, or else after the block.
    fn recover(&mut self) -> bool {
        let mut end = 0;
        // An operation that had all it needs, right in the block, ended
        // where the code is now.
        let whole = |m: &Self| match m.ctls[m.nc - 1] {
            Ctl::Op { op, base, .. } => m.nc > 1 && matches!(m.ctls[m.nc - 2], Ctl::Body { .. }) && m.nv >= base as usize + exec::operands(op),
            _ => false,
        };
        if self.nc > 0 && whole(self) {
            end = self.pc;
        }
        while self.nc > 0 {
            match self.ctls[self.nc - 1] {
                Ctl::Op { end: 0, .. } | Ctl::Call { .. } => {}
                Ctl::Op { end: e, .. } | Ctl::Fill { end: e, .. } => end = end.max(e as usize),
                // The code goes on after the call.
                Ctl::Body { kind: Body::Method, .. } => {
                    self.pop();
                    end = self.pc;
                    continue;
                }
                Ctl::Body { end: e, base, kind } => {
                    self.nv = base as usize;
                    if end != 0 || matches!(kind, Body::Table | Body::Scope(_)) {
                        self.pc = if end != 0 { end } else { e as usize };
                        return true;
                    }
                    end = e as usize;
                }
            }
            self.pop();
        }
        false
    }

    /// Nothing is being run any more.
    fn clear(&mut self, h: &mut impl Host) {
        while self.nc > 0 {
            self.pop();
        }
        (self.nv, self.scope, self.steps, self.waited, self.sleep) = (0, ROOT, 0, 0, 0);
        if core::mem::take(&mut self.locked) > 0 {
            h.lock(false);
        }
    }

    /// The node of a path as people write it (`\_SB.PCI0.BAT0`).
    pub fn find(&self, path: &str) -> Option<u32> {
        self.find_from(ROOT, path)
    }

    /// The same, from node `at` on.
    pub fn find_from(&self, mut at: u32, path: &str) -> Option<u32> {
        for part in path.trim_start_matches('\\').split('.').filter(|p| !p.is_empty()) {
            let mut name = [b'_'; 4];
            name.get_mut(..part.len())?.copy_from_slice(part.as_bytes());
            at = self.names.child(at, &name)?;
        }
        Some(at)
    }

    pub fn child(&self, at: u32, name: &[u8; 4]) -> Option<u32> {
        self.names.child(at, name)
    }

    pub fn node(&self, id: u32) -> &Node {
        self.names.get(id)
    }

    /// The node after `id` in the walk of all names from the root (its
    /// number is `ROOT`); `into`: also those under `id`.
    pub fn walk(&self, id: u32, into: bool) -> Option<u32> {
        self.names.walk(ROOT, id, into)
    }

    /// The bytes of a string or a buffer.
    pub fn bytes(&self, v: Val) -> &[u8] {
        if let Val::Str(b) | Val::Buf(b) = v { self.mem.bytes(b) } else { &[] }
    }

    pub fn names(&self) -> usize {
        self.names.len()
    }

    /// What the machine said of a device since the last call (its node, the
    /// value).
    pub fn note(&mut self) -> Option<(u32, u32)> {
        let first = self.notes[..self.n_notes].first().copied()?;
        self.notes.copy_within(1..self.n_notes, 0);
        self.n_notes -= 1;
        Some(first)
    }

    /// Starts to read the value of `node`, or to call it with integers;
    /// `run` goes on. Drops what was not finished.
    pub fn start(&mut self, node: u32, args: &[u64], h: &mut impl Host) {
        self.clear(h);
        self.fault = self.begin_call(node, args, h).err();
    }

    fn begin_call(&mut self, node: u32, args: &[u64], h: &mut impl Host) -> Result<(), Error> {
        let base = self.nv;
        // As many as it takes, with zeros for those not given.
        for i in 0..self.takes(node) {
            self.push(Val::Int(args.get(i).map_or(0, |a| a & self.mask)))?;
        }
        if matches!(self.names.get(node).val, Val::Method { .. } | Val::Osi) {
            self.enter(node, base)
        } else {
            let v = self.load_node(node, h)?;
            self.push(v)
        }
    }

    /// Goes on with the call for at most `steps` steps.
    pub fn run(&mut self, steps: u32, h: &mut impl Host) -> Run {
        if let Some(e) = self.fault.take() {
            self.clear(h);
            return Run::Failed(e);
        }
        for _ in 0..steps {
            if self.nc == 0 {
                break;
            }
            if let Err(e) = self.step(h) {
                self.clear(h);
                return Run::Failed(e);
            }
            if self.sleep > 0 {
                return Run::Sleep(core::mem::take(&mut self.sleep));
            }
        }
        if self.nc > 0 {
            return Run::More;
        }
        // Sweeps come in `step` only: what it gave stays until then.
        let v = if self.nv > 0 { self.vals[0] } else { Val::None };
        self.clear(h);
        Run::Done(v)
    }

    /// The whole call at once, sleeps waited out.
    pub fn call(&mut self, node: u32, args: &[u64], h: &mut impl Host) -> Result<Val, Error> {
        self.start(node, args, h);
        self.finish(h)
    }

    /// Function `function` of the device `at`'s `_DSM`, revision 1 of the
    /// kind `id`: what a specification of its own adds to ACPI.
    pub fn special(&mut self, at: u32, id: &[u8; 16], function: u64, h: &mut impl Host) -> Result<Val, Error> {
        let node = self.child(at, b"_DSM").filter(|&n| self.takes(n) == 4).ok_or(Error::NotFound)?;
        self.clear(h);
        // Nothing is swept before the first step, so these stay.
        let args = [self.mem.bytes_of(id).map(Val::Buf), Ok(Val::Int(1)), Ok(Val::Int(function)), self.mem.new_cells(0).map(Val::Pkg)];
        self.fault = args.into_iter().try_for_each(|a| self.push(a?)).and_then(|_| self.enter(node, 0)).err();
        self.finish(h)
    }

    fn finish(&mut self, h: &mut impl Host) -> Result<Val, Error> {
        loop {
            match self.run(STEPS, h) {
                Run::Done(v) => return Ok(v),
                Run::Failed(e) => return Err(e),
                Run::Sleep(ms) => h.delay(ms * 1000),
                Run::More => {}
            }
        }
    }

    /// What `node` holds or gives, asked for in the middle of another call
    /// (a region's `_ADR`), which then goes on as before.
    fn now(&mut self, node: u32, h: &mut impl Host) -> Result<Val, Error> {
        if self.nested == 2 {
            return Err(Error::Deep);
        }
        self.nested += 1;
        let (nc, nv, pc, scope) = (self.nc, self.nv, self.pc, self.scope);
        let mut r = self.begin_call(node, &[], h);
        while r.is_ok() && self.nc > nc {
            r = self.step(h);
            h.delay(core::mem::take(&mut self.sleep) * 1000);
        }
        while self.nc > nc {
            self.pop();
        }
        let v = if self.nv > nv { self.vals[nv] } else { Val::None };
        self.nested -= 1;
        (self.nv, self.pc, self.scope) = (nv, pc, scope);
        r.map(|()| v)
    }

    /// How many arguments `node` takes when named in an expression.
    fn takes(&self, node: u32) -> usize {
        match self.names.get(node).val {
            Val::Method { flags, .. } => (flags & 7) as usize,
            Val::Osi => 1,
            _ => 0,
        }
    }

    fn push(&mut self, v: Val) -> Result<(), Error> {
        *self.vals.get_mut(self.nv).ok_or(Error::Deep)? = v;
        self.nv += 1;
        Ok(())
    }

    fn begin(&mut self, c: Ctl) -> Result<(), Error> {
        *self.ctls.get_mut(self.nc).ok_or(Error::Deep)? = c;
        self.nc += 1;
        Ok(())
    }

    /// Takes away what is on top, finished or not.
    fn pop(&mut self) {
        self.nc -= 1;
        match self.ctls[self.nc] {
            Ctl::Body { kind: Body::Scope(back), .. } => self.scope = back,
            Ctl::Body { kind: Body::Method, .. } => {
                self.nf -= 1;
                let f = &self.frames[self.nf];
                (self.pc, self.scope) = (f.pc as usize, f.scope);
                self.names.drop_owned(f.owned);
            }
            _ => {}
        }
    }

    /// Ends of the block the code is in.
    fn limit(&self) -> usize {
        let body = |c: &Ctl| if let Ctl::Body { end, .. } = c { Some(*end as usize) } else { None };
        self.ctls[..self.nc].iter().rev().find_map(body).unwrap_or(0)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        self.word(1).map(|v| v as u8)
    }

    /// The next `n` bytes, the lowest first.
    fn word(&mut self, n: usize) -> Result<u64, Error> {
        let b = self.code[..self.code_len].get(self.pc..self.pc + n).ok_or(Error::Code)?;
        self.pc += n;
        Ok(b.iter().rev().fold(0, |v, &b| v << 8 | b as u64))
    }

    /// A package's length: one byte, or 4 bits and the 1 to 3 bytes the
    /// first one says.
    fn length(&mut self) -> Result<usize, Error> {
        let lead = self.byte()? as usize;
        let more = lead >> 6;
        Ok(if more == 0 { lead & 0x3F } else { lead & 0xF | (self.word(more)? as usize) << 4 })
    }

    /// The end of the package that starts here (its length counts itself).
    fn package(&mut self) -> Result<usize, Error> {
        let start = self.pc;
        let end = start + self.length()?;
        if end < self.pc || end > self.limit() { Err(Error::Code) } else { Ok(end) }
    }

    /// The name here.
    fn path(&mut self) -> Result<Path, Error> {
        let p = names::path(&self.code[..self.code_len], self.pc)?;
        self.pc = p.end;
        Ok(p)
    }

    fn find_path(&self, scope: u32, p: &Path) -> Result<u32, Error> {
        self.names.find(&self.code[..self.code_len], scope, p)
    }

    fn sweep(&mut self) {
        self.steps = self.steps.saturating_add(self.mem.sweep_cost());
        self.names.mark_all(&mut self.mem);
        let slots = self.frames[..self.nf].iter().flat_map(|f| &f.slots);
        for &v in self.vals[..self.nv].iter().chain(slots) {
            self.mem.mark(v);
        }
        self.mem.sweep();
    }

    /// One step: an operand read, an operation done, a block ended.
    fn step(&mut self, h: &mut impl Host) -> Result<(), Error> {
        self.steps = self.steps.saturating_add(1 + self.names.work.take() / 16 + self.mem.work.take() / 16);
        if self.steps > STEPS || self.waited > WAIT {
            return Err(Error::TooLong);
        }
        // Not under a call of jinxed's own: the one it is made for holds values
        // that are on no stack.
        if self.nested == 0 && self.mem.wants_sweep() {
            self.sweep();
        }
        let Some(top) = self.nc.checked_sub(1) else { return Ok(()) };
        match self.ctls[top] {
            Ctl::Body { kind, base, end } => {
                self.nv = base as usize;
                if self.pc < end as usize {
                    return self.operand(b't', h);
                }
                if self.pc > end as usize {
                    return Err(Error::Code);
                }
                self.pop();
                match kind {
                    Body::While(start) => self.pc = start as usize,
                    Body::Method => self.push(Val::None)?,
                    _ => {}
                }
                Ok(())
            }
            Ctl::Op { op, base, start, end } => match exec::signature(op).unwrap_or(b"").get(self.nv - base as usize + (end != 0) as usize) {
                Some(&want) => self.operand(want, h),
                // Its length lies: what it takes goes past it.
                None if end != 0 && self.pc > end as usize => Err(Error::Code),
                None => {
                    self.nc = top;
                    self.exec(op, base as usize, start as usize, end as usize, h).inspect_err(|_| {
                        // As it was, for `recover`.
                        self.nc = top + 1;
                        self.ctls[top] = Ctl::Op { op, base, start, end };
                    })
                }
            },
            Ctl::Call { node, base } => {
                if self.nv - (base as usize) < self.takes(node) {
                    return self.operand(b't', h);
                }
                self.nc = top;
                self.enter(node, base as usize)
            }
            Ctl::Fill { next, base, end } => self.fill(top, next, base as usize, end as usize, h),
        }
    }

    /// Reads what is next in the code, as what is `want`ed (see
    /// `exec::signature`): one value more on `vals`, now or once what it
    /// takes was read.
    fn operand(&mut self, want: u8, h: &mut impl Host) -> Result<(), Error> {
        let at = self.pc;
        match want {
            b'b' | b'w' | b'D' => {
                let v = self.word(match want { b'b' => 1, b'w' => 2, _ => 4 })?;
                return self.push(Val::Int(v));
            }
            b'n' => {
                self.path()?;
                return self.push(Val::Name(at as u32, self.scope));
            }
            _ => {}
        }
        let refer = want != b't';
        let lead = self.byte()?;
        let v = match lead {
            // No target.
            0x00 if want == b'd' => Val::None,
            0x00 | 0x01 => Val::Int(lead as u64),
            0xFF => Val::Int(self.mask),
            0x0A => Val::Int(self.word(1)?),
            0x0B => Val::Int(self.word(2)?),
            0x0C => Val::Int(self.word(4)?),
            0x0E => Val::Int(self.word(8)? & self.mask),
            0x0D => {
                let text = &self.code[self.pc..self.code_len];
                let n = text.iter().position(|&b| b == 0).ok_or(Error::Code)?;
                self.pc += n + 1;
                Val::Str(self.mem.bytes_of(&text[..n])?)
            }
            0x60..=0x6E => {
                // Locals 0 to 7, then arguments 0 to 6.
                let i = if lead < 0x68 { ARGS as u8 + lead - 0x60 } else { lead - 0x68 };
                let f = self.frames[..self.nf].last().ok_or(Error::Code)?;
                if refer { Val::Slot(f.serial, i) } else { f.slots[i as usize] }
            }
            b if names::starts_name(b) => {
                self.pc = at;
                let p = self.path()?;
                let node = match self.find_path(self.scope, &p) {
                    Ok(node) => node,
                    // `CondRefOf` asks just that; and a table may name what
                    // this machine does not have.
                    Err(Error::NotFound) if self.loading || self.asks_if() => return self.push(Val::None),
                    Err(e) => return Err(e),
                };
                if refer {
                    Val::Node(node, self.names.get(node).gen)
                } else if self.takes(node) > 0 || matches!(self.names.get(node).val, Val::Method { .. }) {
                    return self.begin(Ctl::Call { node, base: self.nv as u32 });
                } else {
                    self.load_node(node, h)?
                }
            }
            _ => {
                let op = if lead == 0x5B { 0x5B00 | self.byte()? as u16 } else { lead as u16 };
                match op {
                    0x5B30 => Val::Int(2),
                    0x5B31 => Val::Debug,
                    _ => {
                        let sig = exec::signature(op).ok_or(Error::Code)?;
                        let end = if sig.first() == Some(&b'P') { self.package()? } else { 0 };
                        return self.begin(Ctl::Op { op, base: self.nv as u32, start: at as u32, end: end as u32 });
                    }
                }
            }
        };
        self.push(v)
    }

    /// Is the operation on top `CondRefOf`?
    fn asks_if(&self) -> bool {
        matches!(self.ctls[..self.nc].last(), Some(Ctl::Op { op: 0x5B12, .. }))
    }

    /// Calls `node`: its arguments are the values from `base`.
    fn enter(&mut self, node: u32, base: usize) -> Result<(), Error> {
        let (at, len) = match self.names.get(node).val {
            Val::Method { at, len, .. } => (at, len),
            _ => {
                let known = match self.vals[base] {
                    Val::Str(s) => exec::osi(self.mem.bytes(s)),
                    _ => false,
                };
                self.nv = base;
                return self.push(Val::Int(if known { self.mask } else { 0 }));
            }
        };
        self.serial = self.serial.wrapping_add(1);
        let f = self.frames.get_mut(self.nf).ok_or(Error::Deep)?;
        *f = Frame { serial: self.serial, pc: self.pc as u32, scope: self.scope, owned: NONE, slots: [Val::None; ARGS + 8] };
        let n = (self.nv - base).min(ARGS);
        f.slots[..n].copy_from_slice(&self.vals[base..base + n]);
        self.begin(Ctl::Body { kind: Body::Method, base: base as u32, end: at + len })?;
        self.nf += 1;
        (self.nv, self.pc, self.scope) = (base, at as usize, node);
        Ok(())
    }

    /// The method being run ends, giving `v`.
    fn leave(&mut self, v: Val) -> Result<(), Error> {
        while self.nc > 0 {
            let c = self.ctls[self.nc - 1];
            if matches!(c, Ctl::Body { kind: Body::Table, .. }) {
                return Err(Error::Code);
            }
            self.pop();
            if let Ctl::Body { kind: Body::Method, base, .. } = c {
                self.nv = base as usize;
                return self.push(v);
            }
        }
        Err(Error::Code)
    }

    /// `Break` and `Continue`: leaves the nearest `While`.
    fn leave_loop(&mut self, again: bool) -> Result<(), Error> {
        while self.nc > 0 {
            match self.ctls[self.nc - 1] {
                Ctl::Body { kind: Body::Method | Body::Table, .. } => break,
                Ctl::Body { kind: Body::While(start), base, end } => {
                    self.pop();
                    self.nv = base as usize;
                    self.pc = if again { start } else { end } as usize;
                    return Ok(());
                }
                _ => self.pop(),
            }
        }
        Err(Error::Code)
    }

    /// The next element of the package on `vals` just before `base`.
    fn fill(&mut self, top: usize, next: u32, base: usize, end: usize, h: &mut impl Host) -> Result<(), Error> {
        let Val::Pkg(pkg) = self.vals[base - 1] else { return Err(Error::Type) };
        let mut next = next;
        if self.nv > base {
            let v = self.mem.copy(self.vals[base])?;
            self.mem.cells_mut(pkg)[next as usize] = v;
            self.nv = base;
            next += 1;
        }
        if self.pc >= end || next as usize >= self.mem.len(pkg) {
            (self.pc, self.nc) = (end, top);
            return Ok(());
        }
        self.ctls[top] = Ctl::Fill { next, base: base as u32, end: end as u32 };
        let at = self.pc;
        if !self.code.get(at).is_some_and(|&b| names::starts_name(b)) {
            return self.operand(b't', h);
        }
        // A name stands for the value it has, or else for the thing.
        let p = self.path()?;
        let v = match self.find_path(self.scope, &p) {
            Ok(node) if !self.loading => match self.names.get(node).val {
                v @ (Val::Int(_) | Val::Str(_) | Val::Buf(_) | Val::Pkg(_)) => v,
                _ => Val::Node(node, self.names.get(node).gen),
            },
            _ => Val::Name(at as u32, self.scope),
        };
        self.push(v)
    }

    /// Says that a device changed, for `note`.
    fn notify(&mut self, node: u32, value: u32) {
        if self.n_notes < NOTES && !self.notes[..self.n_notes].contains(&(node, value)) {
            self.notes[self.n_notes] = (node, value);
            self.n_notes += 1;
        }
    }
}
