//! kiro's syscalls, and safe wrappers for them.
//!
//! `int 0x4A` with the number in rax and up to three arguments in rdi,
//! rsi and rdx; the result comes back in rax, every other register as it
//! was. Texts and byte buffers go to kiro as a pointer to a "value": a u64
//! length followed by the bytes (see `Value`), except for `print`, which
//! takes a pointer and a length.

use alloc::vec::Vec;

pub const PRINT: u64 = 1;
pub const EXIT: u64 = 2;
pub const ALLOC: u64 = 4;
pub const FILE_SIZE: u64 = 5;
pub const READ_FILE: u64 = 6;
pub const WRITE_FILE: u64 = 7;
pub const ARGS: u64 = 8;
pub const YIELD: u64 = 9;
pub const SLEEP: u64 = 10;
pub const TIME: u64 = 11;
pub const SPAWN: u64 = 12;
pub const WAIT: u64 = 13;
pub const WINDOW: u64 = 15;
pub const DRAW: u64 = 16;
pub const EVENT: u64 = 17;
pub const CONNECT: u64 = 18;
pub const SEND: u64 = 19;
pub const RECEIVE: u64 = 20;
pub const CLOSE: u64 = 21;
pub const PING: u64 = 22;
pub const NET_STATUS: u64 = 23;
pub const CONNECT_TLS: u64 = 24;
pub const WINDOW_SIZE: u64 = 25;
pub const LIST: u64 = 26;

/// kiro's "no": -1.
pub const FAIL: u64 = u64::MAX;
/// kiro prints at most this much in one call.
const MAX_PRINT: usize = 64 << 10;

/// A raw syscall.
///
/// # Safety
/// Pointers among the arguments must be what the syscall expects.
#[inline(always)]
pub unsafe fn call(n: u64, a: u64, b: u64, c: u64) -> u64 {
    let r: u64;
    // The interrupt switches to kiro's own stack: the program's is not
    // touched.
    core::arch::asm!("int 0x4a", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, options(nostack));
    r
}

/// A value as kiro reads it: `[len: u64][bytes]`, 8-aligned, in the
/// program's memory.
pub(crate) struct Value {
    words: Vec<u64>,
}

impl Value {
    /// `n` zero bytes.
    pub fn zeroed(n: usize) -> Value {
        let mut words = alloc::vec![0u64; 1 + n.div_ceil(8)];
        words[0] = n as u64;
        Value { words }
    }

    pub fn of(bytes: &[u8]) -> Value {
        let mut v = Value::zeroed(bytes.len());
        v.bytes_mut().copy_from_slice(bytes);
        v
    }

    pub fn len(&self) -> usize {
        self.words[0] as usize
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        let n = self.len();
        // SAFETY: the words after the length hold at least len bytes.
        unsafe { core::slice::from_raw_parts_mut(self.words.as_mut_ptr().add(1) as *mut u8, n) }
    }

    /// The address kiro takes.
    pub fn addr(&self) -> u64 {
        self.words.as_ptr() as u64
    }
}

/// Prints on jyu (or in the log, for a service). Characters outside
/// printable ASCII come out as `?`.
pub fn print(s: &str) {
    for piece in s.as_bytes().chunks(MAX_PRINT) {
        unsafe { call(PRINT, piece.as_ptr() as u64, piece.len() as u64, 0) };
    }
}

/// Prints formatted text with no allocation: what `print!` and
/// `println!` use.
pub fn print_fmt(args: core::fmt::Arguments) {
    let mut out = Buffered { buf: [0; 256], n: 0 };
    let _ = core::fmt::Write::write_fmt(&mut out, args);
    out.flush();
}

/// Text gathered in a small buffer, printed when it is full or at the end.
pub(crate) struct Buffered {
    pub buf: [u8; 256],
    pub n: usize,
}

impl Buffered {
    pub fn flush(&mut self) {
        if self.n > 0 {
            unsafe { call(PRINT, self.buf.as_ptr() as u64, self.n as u64, 0) };
            self.n = 0;
        }
    }
}

impl core::fmt::Write for Buffered {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.n == self.buf.len() {
                self.flush();
            }
            self.buf[self.n] = b;
            self.n += 1;
        }
        Ok(())
    }
}

/// Ends the program with `code`.
pub fn exit(code: i64) -> ! {
    unsafe { call(EXIT, code as u64, 0, 0) };
    // kiro never comes back from exit.
    loop {}
}

/// `n` zeroed bytes from kiro's heap, 8-aligned, never freed (the global
/// allocator is built on this). kiro ends the program if its heap is full.
pub fn alloc_raw(n: usize) -> *mut u8 {
    let at = unsafe { call(ALLOC, n as u64, 0, 0) };
    (at + 8) as *mut u8
}

/// The program's arguments: what follows its name on the command line.
pub fn args() -> &'static str {
    let at = unsafe { call(ARGS, 0, 0, 0) };
    if at == 0 || at == FAIL {
        return "";
    }
    // SAFETY: kiro's args value lives on the heap until the program ends.
    let bytes = unsafe { core::slice::from_raw_parts((at + 8) as *const u8, *(at as *const u64) as usize) };
    core::str::from_utf8(bytes).unwrap_or("")
}

/// The size of a file; `None` if it is missing, a folder or private.
pub fn file_size(path: &str) -> Option<u32> {
    let p = Value::of(path.as_bytes());
    match unsafe { call(FILE_SIZE, p.addr(), 0, 0) } {
        FAIL => None,
        n => Some(n as u32),
    }
}

/// Reads a whole file into `out` (replacing what it held). False if it
/// cannot be read.
pub fn read_file(path: &str, out: &mut Vec<u8>) -> bool {
    let Some(size) = file_size(path) else { return false };
    let p = Value::of(path.as_bytes());
    let mut buf = Value::zeroed(size as usize);
    let n = unsafe { call(READ_FILE, p.addr(), buf.addr(), 0) };
    if n == FAIL || n > size as u64 {
        return false;
    }
    out.clear();
    out.extend_from_slice(&buf.bytes_mut()[..n as usize]);
    true
}

/// What a folder holds: names, with a `/` after each folder's. `None` if
/// it is not a folder. (The account file is never named.)
pub fn list(folder: &str) -> Option<alloc::vec::Vec<alloc::string::String>> {
    let p = Value::of(folder.as_bytes());
    let mut room = 4096usize;
    loop {
        let mut buf = Value::zeroed(room);
        let need = unsafe { call(LIST, p.addr(), buf.addr(), 0) };
        if need == FAIL {
            return None;
        }
        let need = need as usize;
        if need <= room {
            let text = core::str::from_utf8(&buf.bytes_mut()[..need]).ok()?;
            return Some(text.lines().map(alloc::string::String::from).collect());
        }
        // Things came in the meantime, or the first try was too small.
        if room >= 16 << 20 {
            return None;
        }
        room = need.max(room * 2);
    }
}

/// Creates or replaces a file. False on an error, and under /jiro/system
/// (which only jsh changes).
pub fn write_file(path: &str, data: &[u8]) -> bool {
    let p = Value::of(path.as_bytes());
    let d = Value::of(data);
    unsafe { call(WRITE_FILE, p.addr(), d.addr(), data.len() as u64) == 0 }
}

/// Milliseconds since jiro started.
pub fn time_ms() -> u64 {
    unsafe { call(TIME, 0, 0, 0) }
}

pub fn sleep(ms: u64) {
    unsafe { call(SLEEP, ms, 0, 0) };
}

/// Lets the other programs run now.
pub fn yield_now() {
    unsafe { call(YIELD, 0, 0, 0) };
}

/// Starts a program (as jsh's `go` would); its task number.
pub fn spawn(program: &str, args: &str) -> Option<u32> {
    let (p, a) = (Value::of(program.as_bytes()), Value::of(args.as_bytes()));
    match unsafe { call(SPAWN, p.addr(), a.addr(), 0) } {
        FAIL => None,
        id => Some(id as u32),
    }
}

/// Waits for a task this program started: its exit code; -2 if it
/// crashed or was stopped, -1 if there is no such task.
pub fn wait(task: u32) -> i64 {
    unsafe { call(WAIT, task as u64, 0, 0) as i64 }
}
