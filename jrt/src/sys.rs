//! jinxed's syscalls, and safe wrappers for them.
//!
//! `int 0x4A` with the number in rax and up to three arguments in rdi,
//! rsi and rdx; the result comes back in rax, every other register as it
//! was. Texts and byte buffers go to jinxed as a pointer to a "value": a u64
//! length followed by the bytes (see `Value`), except for `print`, which
//! takes a pointer and a length.

use alloc::vec::Vec;
use lang::t;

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
pub const CLIP_SET: u64 = 27;
pub const CLIP_GET: u64 = 28;
pub const MAKE_FOLDER: u64 = 29;
pub const DELETE: u64 = 30;
pub const RENAME: u64 = 31;
pub const READ_AT: u64 = 32;
pub const APPEND: u64 = 33;
pub const LAUNCH: u64 = 34;
pub const FULL_PATH: u64 = 35;
pub const RESIZE: u64 = 36;
pub const MAKE_LINK: u64 = 37;
pub const ALONE: u64 = 38;
pub const RUN_APART: u64 = 39;
pub const BUS_NEXT: u64 = 40;
pub const BUS_SEND: u64 = 41;
pub const SHOW: u64 = 42;
pub const ENDED: u64 = 43;
pub const NOTIFY: u64 = 52;
pub const NOTIFY_NEXT: u64 = 53;
pub const KEEP_SCREEN: u64 = 54;
pub const SCREENSHOT: u64 = 55;
pub const BUS_FILE: u64 = 56;
pub const RANDOM: u64 = 57;
pub const DATE: u64 = 58;
pub const PLAY: u64 = 59;
pub const MACHINE: u64 = 60;
pub const STOP: u64 = 61;
pub const CAMERA: u64 = 62;
pub const DRAG: u64 = 70;
pub const DROPPED: u64 = 71;
const OPEN_ITEM: u64 = 72;

/// jinxed's "no": -1.
pub const FAIL: u64 = u64::MAX;
/// jinxed prints at most this much in one call.
const MAX_PRINT: usize = 64 << 10;

/// A raw syscall.
///
/// # Safety
/// Pointers among the arguments must be what the syscall expects.
#[inline(always)]
pub unsafe fn call(n: u64, a: u64, b: u64, c: u64) -> u64 {
    let r: u64;
    // The interrupt switches to jinxed's own stack: the program's is not
    // touched.
    core::arch::asm!("int 0x4a", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, options(nostack));
    r
}

/// A value as jinxed reads it: `[len: u64][bytes]`, 8-aligned, in the
/// program's memory.
pub struct Value {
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

    /// The address jinxed takes.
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
    // jinxed never comes back from exit.
    loop {}
}

/// `n` zeroed bytes from jinxed's heap, 8-aligned, never freed (the global
/// allocator is built on this). jinxed ends the program if its heap is full.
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
    // SAFETY: jinxed's args value lives on the heap until the program ends.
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
    // One more byte: filled, the file grew meanwhile.
    let mut buf = Value::zeroed(size as usize + 1);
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

/// Creates or replaces a file. False on an error, and under /arcane/system
/// (which only jsh changes).
pub fn write_file(path: &str, data: &[u8]) -> bool {
    let p = Value::of(path.as_bytes());
    let d = Value::of(data);
    unsafe { call(WRITE_FILE, p.addr(), d.addr(), data.len() as u64) == 0 }
}

/// 0, or an error's code (`error_text`).
fn change(r: u64) -> Result<(), i64> {
    if r == 0 { Ok(()) } else { Err(r as i64) }
}

/// What a code of `make_folder`, `delete`, `rename` or `append` means
/// (they are jinxed's: `change_code` in jinxed/src/fs.rs).
pub fn error_text(code: i64) -> &'static str {
    match code {
        -2 => t!("it is no longer there"),
        -3 => t!("that name is taken"),
        -4 => t!("the disk cannot hold that name"),
        -5 => t!("the name is too long"),
        -6 => t!("the disk is full"),
        -7 => t!("the folder is not empty"),
        -8 => t!("a folder cannot go into itself"),
        -9 => t!("arcane keeps that as it is"),
        _ => t!("the disk gave an error"),
    }
}

pub fn make_folder(path: &str) -> Result<(), i64> {
    let p = Value::of(path.as_bytes());
    change(unsafe { call(MAKE_FOLDER, p.addr(), 0, 0) })
}

/// Makes the symbolic link `path`, naming `to` (as it is: Linux programs
/// follow it, arcane's own see a file).
pub fn make_link(path: &str, to: &str) -> Result<(), i64> {
    let (p, t) = (Value::of(path.as_bytes()), Value::of(to.as_bytes()));
    change(unsafe { call(MAKE_LINK, p.addr(), t.addr(), 0) })
}

/// Deletes a file, or an empty folder.
pub fn delete(path: &str) -> Result<(), i64> {
    let p = Value::of(path.as_bytes());
    change(unsafe { call(DELETE, p.addr(), 0, 0) })
}

/// Gives a file or a folder another path on the same disk (a stick is a
/// disk of its own), never over what is there.
pub fn rename(from: &str, to: &str) -> Result<(), i64> {
    let (f, t) = (Value::of(from.as_bytes()), Value::of(to.as_bytes()));
    change(unsafe { call(RENAME, f.addr(), t.addr(), 0) })
}

/// Reads at most `n` bytes of a file from `offset` on: fewer at its end,
/// `None` if it cannot be read.
pub fn read_at(path: &str, offset: u32, n: usize) -> Option<Vec<u8>> {
    let p = Value::of(path.as_bytes());
    let mut buf = Value::zeroed(n);
    let got = unsafe { call(READ_AT, p.addr(), buf.addr(), offset as u64) };
    if got > n as u64 {
        return None;
    }
    Some(buf.bytes_mut()[..got as usize].to_vec())
}

/// Adds `data` at the end of a file, made if it is not there.
pub fn append(path: &str, data: &[u8]) -> Result<(), i64> {
    let (p, d) = (Value::of(path.as_bytes()), Value::of(data));
    change(unsafe { call(APPEND, p.addr(), d.addr(), 0) })
}

/// Puts `text` in the clipboard. False past 64 KiB, and while the
/// program's window does not have the keys.
pub fn clip_set(text: &str) -> bool {
    let t = Value::of(text.as_bytes());
    unsafe { call(CLIP_SET, t.addr(), 0, 0) == 0 }
}

/// The clipboard's text; `None` while the program's window does not have
/// the keys.
pub fn clip_get() -> Option<alloc::string::String> {
    // jinxed never holds more than this.
    let mut buf = Value::zeroed(64 << 10);
    let n = unsafe { call(CLIP_GET, buf.addr(), 0, 0) };
    if n > buf.len() as u64 {
        return None;
    }
    core::str::from_utf8(&buf.bytes_mut()[..n as usize]).ok().map(alloc::string::String::from)
}

/// The user drags the file or folder `path` out of the program's window: only
/// while the button is down in it. `openers` has a line for each program of
/// the dock that opens it (its name there, a tab, what it is given), and
/// `picture` is 64 x 64 pixels as those of a clear window.
/// Then this window gets no more of the button; `Event::Over` tells of it.
pub fn drag(path: &str, openers: &str, picture: &[u32]) -> bool {
    let bytes: Vec<u8> = picture.iter().flat_map(|p| p.to_le_bytes()).collect();
    let (p, o, b) = (Value::of(path.as_bytes()), Value::of(openers.as_bytes()), Value::of(&bytes));
    unsafe { call(DRAG, p.addr(), o.addr(), b.addr()) == 0 }
}

/// What `Event::Drop` told of: its path, once.
pub fn dropped() -> Option<alloc::string::String> {
    let mut v = Value::zeroed(4096);
    let n = unsafe { call(DROPPED, v.addr(), 0, 0) };
    (n != FAIL).then(|| core::str::from_utf8(&v.bytes_mut()[..n as usize]).ok().map(alloc::string::String::from)).flatten()
}

/// Opens what the arcane menu has by this name ("files", "browser", an
/// installed program's), or a page of the settings ("settings/2"). False
/// while this program's window does not have the keys.
pub fn open_item(what: &str) -> bool {
    unsafe { call(OPEN_ITEM, Value::of(what.as_bytes()).addr(), 0, 0) == 0 }
}

/// Starts the program at `path` for the user, on its own: its window comes
/// in front, it stays when this program ends, and there is nothing to
/// wait for. Its arguments: `args` (256 bytes at most), as they are, so a
/// path with spaces stays one. `None` while this program's window does not
/// have the keys, and if there is no such program.
pub fn launch(path: &str, args: &str) -> Option<u32> {
    let (p, a) = (Value::of(path.as_bytes()), Value::of(args.as_bytes()));
    match unsafe { call(LAUNCH, p.addr(), a.addr(), 0) } {
        FAIL => None,
        id => Some(id as u32),
    }
}

/// `path`, from the folder this program was started in, as a path from `/`
/// without `.` nor `..`.
pub fn full_path(path: &str) -> Option<alloc::string::String> {
    let p = Value::of(path.as_bytes());
    let mut buf = Value::zeroed(256);
    let n = unsafe { call(FULL_PATH, p.addr(), buf.addr(), 0) };
    let bytes = buf.bytes_mut().get(..usize::try_from(n).ok()?)?;
    core::str::from_utf8(bytes).ok().map(alloc::string::String::from)
}

/// Milliseconds since arcane started.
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
    spawn_as(program, args, 0)
}

/// The same, for the program on bus connection `conn`, which asked for it:
/// the window comes in front if that program has the keys.
pub fn spawn_for(conn: u32, program: &str, args: &str) -> Option<u32> {
    spawn_as(program, args, conn as u64 + 1)
}

fn spawn_as(program: &str, args: &str, asks: u64) -> Option<u32> {
    let (p, a) = (Value::of(program.as_bytes()), Value::of(args.as_bytes()));
    match unsafe { call(SPAWN, p.addr(), a.addr(), asks) } {
        FAIL => None,
        id => Some(id as u32),
    }
}

/// True if this program is not running a second time: for one that must
/// not change the same files as another of itself. Those that only wait for
/// what they run apart do not count.
pub fn alone() -> bool {
    unsafe { call(ALONE, 0, 0, 0) == 1 }
}

/// True if nothing run apart sees `folder` or a thing in it.
pub fn unused(folder: &str) -> bool {
    let p = Value::of(folder.as_bytes());
    unsafe { call(ALONE, p.addr(), 0, 0) == 1 }
}

/// Starts a Linux program that sees only what `plan` shows it
/// (`jinxed::linux::view`): its task number.
pub fn run_apart(plan: &str) -> Option<u32> {
    let p = Value::of(plan.as_bytes());
    match unsafe { call(RUN_APART, p.addr(), 0, 0) } {
        FAIL => None,
        id => Some(id as u32),
    }
}

/// What `Bus::next` gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusEvent<'a> {
    /// From a connection, how many files, and the bytes they came with.
    Bytes(u32, u32, &'a [u8]),
    /// A connection is over; its number may come again for another.
    Closed(u32),
    /// The program ended: `wait` gives its code.
    Ended,
    /// Nothing in time.
    Late,
}

/// The bus of a program started with `run_apart` and a `bus` line: what it
/// says there, and the answers.
pub struct Bus {
    buf: Value,
}

impl Bus {
    pub fn new() -> Bus {
        Bus { buf: Value::zeroed(16 << 10) }
    }

    /// Waits at most `ms` for something, or for all that is left of the
    /// application to end.
    pub fn next(&mut self, ms: u32) -> BusEvent<'_> {
        let r = unsafe { call(BUS_NEXT, self.buf.addr(), ms as u64, 0) };
        match (r, r as u32 as usize) {
            (FAIL, _) => BusEvent::Late,
            (r, _) if r == FAIL - 1 => BusEvent::Ended,
            (r, 0) => BusEvent::Closed((r >> 32) as u8 as u32),
            (r, n) => BusEvent::Bytes((r >> 32) as u8 as u32, (r >> 40) as u32, &self.buf.bytes_mut()[..n]),
        }
    }

    /// Sends what there is room for: how many bytes; `None` if the
    /// connection is over.
    pub fn send(&self, conn: u32, data: &[u8]) -> Option<usize> {
        let d = Value::of(data);
        match unsafe { call(BUS_SEND, conn as u64, d.addr(), 0) } {
            FAIL => None,
            n => Some(n as usize),
        }
    }
}

impl Default for Bus {
    fn default() -> Self {
        Self::new()
    }
}

/// The path of the first file bus connection `conn` sent that was not used
/// yet, and whether the program may change it. None: there is none, or it is
/// a pipe or such.
pub fn bus_file(conn: u32) -> Option<(alloc::string::String, bool)> {
    let mut buf = Value::zeroed(4096);
    match unsafe { call(BUS_FILE, conn as u64, buf.addr(), 0) } {
        FAIL => None,
        n => Some((core::str::from_utf8(buf.bytes_mut().get(..n as u32 as usize)?).ok()?.into(), n >> 32 != 0)),
    }
}

/// Writes `data` to that file, a pipe or a socket, and closes it: how much
/// it took.
pub fn bus_file_write(conn: u32, data: &[u8]) -> usize {
    let d = Value::of(data);
    match unsafe { call(BUS_FILE, conn as u64 | 1 << 32, d.addr(), 0) } {
        FAIL => 0,
        n => n as usize,
    }
}

/// Closes that file. False: there is none.
pub fn bus_file_close(conn: u32) -> bool {
    let d = Value::of(&[0]);
    unsafe { call(BUS_FILE, conn as u64 | 2 << 32, d.addr(), 0) != FAIL }
}

/// Ends bus connection `conn`: its program hears so.
pub fn bus_close(conn: u32) {
    let d = Value::of(&[0]);
    unsafe { call(BUS_FILE, conn as u64 | 3 << 32, d.addr(), 0) };
}

/// Shows a notification, as `text` says (`jinxed::notify`: `title`, a tab, and
/// it; and the same for `text`, `button`, `ms`...): its number. None: too
/// many came from this program.
pub fn notify(text: &str) -> Option<u32> {
    let t = Value::of(text.as_bytes());
    match unsafe { call(NOTIFY, t.addr(), 0, 0) } {
        FAIL => None,
        id => Some(id as u32),
    }
}

/// What became of one of this program's notifications: its number, and 1 (it
/// showed long enough), 2 (the user closed it), 3 (the program did), 4 (newer
/// ones took its place), 16 and 17 (its buttons) or 18 (the rest of it was
/// clicked). Does not wait.
pub fn notify_next() -> Option<(u32, u8)> {
    match unsafe { call(NOTIFY_NEXT, 0, 0, 0) } {
        FAIL => None,
        n => Some(((n >> 8) as u32, n as u8)),
    }
}

/// Keeps the screen from locking by itself (or no more), until this program
/// ends. Whether it is locked now.
pub fn keep_screen(on: bool) -> bool {
    unsafe { call(KEEP_SCREEN, on as u64, 0, 0) == 1 }
}

/// Saves a picture of the screen; its path. For a program whose window has
/// the keys, or that asks the user for others (`Bus`); one a second.
pub fn screenshot() -> Option<alloc::string::String> {
    let mut buf = Value::zeroed(256);
    match unsafe { call(SCREENSHOT, buf.addr(), 0, 0) } {
        FAIL => None,
        n => core::str::from_utf8(buf.bytes_mut().get(..n as usize)?).ok().map(Into::into),
    }
}

/// `N` bytes nobody can guess.
pub fn random<const N: usize>() -> Option<[u8; N]> {
    let mut buf = Value::zeroed(N);
    (unsafe { call(RANDOM, buf.addr(), 0, 0) } == 0).then(|| buf.bytes_mut().try_into().ok()).flatten()
}

/// Why the camera is not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoCamera {
    /// None is plugged in.
    None,
    /// Another program has it.
    Busy,
    /// The user was asked; call again.
    Asked,
    No,
}

/// Opens the camera for pictures no larger than `w` x `h`, if it has such:
/// how their pixels are (`jinxed::usb::video::Kind`), and their size. Only
/// for arcane's own programs.
pub fn open_camera(w: u16, h: u16) -> Result<(u8, u16, u16), NoCamera> {
    match unsafe { call(CAMERA, 1, (w as u64) << 16 | h as u64, 0) } {
        FAIL => Err(NoCamera::None),
        n if n == FAIL - 1 => Err(NoCamera::Busy),
        n if n == FAIL - 2 => Err(NoCamera::Asked),
        n if n == FAIL - 3 => Err(NoCamera::No),
        n => Ok(((n >> 32) as u8, (n >> 16) as u16, n as u16)),
    }
}

/// The newest picture of the open camera into `buf`, and its length: 0 if
/// there is none since the last one. `None` if it is gone.
pub fn camera_picture(buf: &mut Value) -> Option<usize> {
    match unsafe { call(CAMERA, 2, buf.addr(), 0) } {
        FAIL => None,
        n => Some((n as usize).min(buf.len())),
    }
}

pub fn close_camera() {
    unsafe { call(CAMERA, 3, 0, 0) };
}

/// Seconds since 1970, by the clock on the wall.
pub fn date() -> i64 {
    unsafe { call(DATE, 0, 0, 0) as i64 }
}

/// Who uses the machine, and how much: the lines `jinxed::watch` writes.
/// `None` for a program that the user did not start from arcane.
pub fn machine() -> Option<alloc::string::String> {
    // 256 tasks, each a line of up to 80 bytes, take less.
    let mut buf = Value::zeroed(32 << 10);
    let n = unsafe { call(MACHINE, buf.addr(), 0, 0) };
    let bytes = buf.bytes_mut().get(..usize::try_from(n).ok()?)?;
    core::str::from_utf8(bytes).ok().map(alloc::string::String::from)
}

/// Ends the program of task `id` and what it started, as jsh's `stop` does.
/// Only while this program's window has the keys.
pub fn stop(id: u32) -> bool {
    unsafe { call(STOP, id as u64, 0, 0) == 0 }
}

/// Lets the application this program runs apart, with a `bus`, see and change
/// the file or folder at `path`.
pub fn show(path: &str) -> bool {
    let p = Value::of(path.as_bytes());
    unsafe { call(SHOW, p.addr(), 0, 0) == 0 }
}

/// Did task `task`, which this program started, end? `wait` then does not
/// wait.
pub fn has_ended(task: u32) -> bool {
    unsafe { call(ENDED, task as u64, 0, 0) == 1 }
}

/// Waits for a task this program started: its exit code; -2 if it
/// crashed or was stopped, -1 if there is no such task.
pub fn wait(task: u32) -> i64 {
    unsafe { call(WAIT, task as u64, 0, 0) as i64 }
}
