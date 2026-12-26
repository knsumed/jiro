//! The camera (`xhci::video`), for one program at a time: a Linux one through
//! /dev/video0 (`lx::video`), or one of arcane's by a syscall. It sends only
//! while that program wants pictures, the user let it (once for a program,
//! by its path, as the firewall does with ports) and the screen is not
//! locked; the taskbar says so as long as it does, and a little longer.
//! Who may listen to the microphone (`lx::snd`) is asked, kept and shown the
//! same way.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::fs::Path;
use jinxed::linux::PAGE;
use jinxed::net::wall::{who, Questions, Rules, FILE_MAX};
use jinxed::settings::draw::Buf;
use jinxed::usb::video::{Kind, Mode, Part};

use crate::lx::{memfd, snd};
use crate::xhci::video as usb;
use crate::{disk, process, sched, ui};

const PATH: &str = "/arcane/system/camera.txt";
/// The rules are the firewall's, whose form the file has: a door for each.
pub const SEE: u16 = 1;
pub const HEAR: u16 = 2;
/// How often one program may ask, until the next start.
const ASKS: u16 = 4;
pub const BUFS: usize = 8;
/// After it failed to start, or stopped by itself: again in this long, this
/// many times.
const AGAIN_MS: u64 = 500;
const TRIES: u32 = 3;
/// The sign is seen for this long at least.
const SIGN_MS: u64 = 2000;

static mut RULES: Rules = Rules::new();
static mut QUESTIONS: Questions = Questions::new();
/// For each door, the question that waits, and whose it is.
static mut ASKED: [Option<(u32, u64)>; 2] = [None; 2];
/// The microphone's sign is seen until then, at least.
static mut HEARD: u64 = 0;

fn rules_now() -> &'static mut Rules {
    // SAFETY: jinxed is never interrupted by a task in kernel code, the timer
    // does not look, and borrows are short.
    unsafe { &mut *addr_of_mut!(RULES) }
}

fn questions() -> &'static mut Questions {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(QUESTIONS) }
}

fn asked(door: u16) -> &'static mut Option<(u32, u64)> {
    // SAFETY: as above.
    unsafe { &mut (*addr_of_mut!(ASKED))[(door == HEAR) as usize] }
}

pub fn init() {
    let mut text = [0u8; FILE_MAX + 1];
    let n = disk::files().read(PATH, 0, &mut text).unwrap_or(0).min(text.len());
    *rules_now() = Rules::parse(&text[..n]);
    // A line that says "off" opens a firewall; no line opens this.
    rules_now().on = true;
}

/// The programs that may see or listen, each with its door.
pub fn allowed() -> impl Iterator<Item = (u16, &'static str)> {
    rules_now().each().filter(is_ours)
}

fn is_ours((door, path): &(u16, &str)) -> bool {
    matches!(*door, SEE | HEAR) && !path.is_empty()
}

fn save() -> bool {
    let mut text = Buf::<FILE_MAX>::new();
    let _ = rules_now().write(&mut text);
    disk::files().write(PATH, text.as_str().as_bytes()).is_ok()
}

/// The user takes it back from program `i` of `allowed`: what it sees or
/// hears now ends too.
pub fn forbid(i: usize) -> bool {
    let Some((at, (door, _))) = rules_now().each().enumerate().filter(|(_, r)| is_ours(r)).nth(i) else { return true };
    rules_now().remove(at);
    if door == HEAR {
        snd::silence();
    } else if cam().wants {
        stop();
        cam().failed = true;
        wake();
    }
    save()
}

/// `path`, or all in it, is written, moved or replaced: what was there had
/// the user's leave, not what is there now.
pub fn changed(path: &str) {
    if !rules_now().forget(path) {
        return;
    }
    let _ = writeln!(crate::serial::Serial, "camera: {path} changed: what was there may no more");
    questions().forget(path);
    snd::silence();
    if cam().wants {
        stop();
        cam().failed = true;
        wake();
    }
    save();
}

/// The user pressed the button of question `id`.
pub fn answered(id: u32) -> Result<(), &'static str> {
    let Some((path, n)) = questions().take(id) else { return Ok(()) };
    let door = n >> 8;
    if !rules_now().allow(door, path.as_str()) {
        return Err(lang::key!("too many programs are allowed already: settings, privacy"));
    }
    // Should the leave be taken back, it may ask again.
    *asked(door) = None;
    let (what, does) = if door == HEAR { ("microphone", "hear") } else { ("camera", "see") };
    let _ = writeln!(crate::serial::Serial, "{}: {} may {}", what, path.as_str(), does);
    if save() { Ok(()) } else { Err(lang::key!("not saved: the disk said no")) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// The user is asked.
    Wait,
    No,
}

/// May the program at `path` through `door`? If the user never said, they are asked now:
/// one question at a time, and a few times for a program at most.
pub fn may(door: u16, path: &Path) -> Answer {
    // With no taskbar there is no sign, and no question. The camera waits
    // for the screen to be unlocked; the microphone would not.
    if !ui::has_bar() || door == HEAR && ui::locked() {
        return Answer::No;
    }
    let who = who(path.as_str());
    if rules_now().lets_in(who, door) {
        return Answer::Yes;
    }
    if let Some((id, whose)) = *asked(door) {
        if ui::notes::camera_waits(id) {
            return if whose == who { Answer::Wait } else { Answer::No };
        }
        *asked(door) = None;
        if whose == who {
            return Answer::No;
        }
    }
    match (1..=ASKS).find_map(|n| questions().ask(path, door << 8 | n, ui::notes::camera_waits)) {
        Some(id) => {
            *asked(door) = Some((id, who));
            ui::notes::camera_asks(id, path.as_str(), door == HEAR);
            Answer::Wait
        }
        None => Answer::No,
    }
}

/// Who has the camera.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// The file `open` of a Linux program.
    File(u32),
    /// A program of arcane's.
    Task(u32),
}

/// The pictures asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub kind: Kind,
    pub w: u16,
    pub h: u16,
    pub time: u32,
    format: u8,
    frame: u8,
    /// The camera's (`usb::Camera::gen`).
    gen: u32,
}

impl Shape {
    pub fn bytes(&self) -> u32 {
        self.kind.bytes(self.w as u32, self.h as u32)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Free,
    /// It waits for a picture.
    Queued,
    /// It has one.
    Done,
}

#[derive(Clone, Copy)]
pub struct Picture {
    pub mem: (u8, u16),
    pub state: State,
    pub mapped: bool,
    /// Bytes in it, its number, and when it was whole (ns).
    pub used: u32,
    pub seq: u32,
    pub at: u64,
    /// The order they were queued in.
    turn: u32,
}

pub struct Cam {
    pub shape: Option<Shape>,
    owner: Option<Owner>,
    pub bufs: [Option<Picture>; BUFS],
    /// The program wants pictures; the camera sends them; it is gone, or
    /// does not work.
    pub wants: bool,
    runs: bool,
    pub failed: bool,
    tries: u32,
    again: u64,
    /// Which one is being filled.
    filling: Option<usize>,
    seq: u32,
    /// When the last picture came, in ns.
    last: u64,
    turn: u32,
    /// Until when the sign shows, at least.
    sign: u64,
}

static mut CAM: Cam = Cam { shape: None, owner: None, bufs: [None; BUFS], wants: false, runs: false, failed: false, tries: 0, again: 0, filling: None, seq: 0, last: 0, turn: 0, sign: 0 };

pub fn cam() -> &'static mut Cam {
    // SAFETY: jinxed runs one task at a time, and the timer only while a
    // program or no one runs; borrows are short.
    unsafe { &mut *addr_of_mut!(CAM) }
}

fn wake() {
    crate::lx::video::wake();
}

/// Does the camera send, does the microphone hear, or did they just now?
pub fn seen() -> [bool; 2] {
    let now = sched::now_ms();
    // SAFETY: as above.
    [cam().runs || now < cam().sign, snd::listening() || now < unsafe { HEARD }]
}

/// The program at `path` begins to listen.
pub fn hears(path: &Path) {
    let _ = writeln!(crate::serial::Serial, "microphone: {} hears", path.as_str());
    // SAFETY: as above.
    unsafe { HEARD = sched::now_ms() + SIGN_MS };
}

pub fn there() -> bool {
    usb::camera().is_some()
}

pub fn modes() -> impl Iterator<Item = Mode<'static>> + Clone {
    usb::camera().into_iter().flat_map(|c| c.modes())
}

fn shape_of(m: &Mode, time: u32) -> Option<Shape> {
    Some(Shape { kind: m.kind, w: m.w, h: m.h, time: m.near(time), format: m.format, frame: m.frame, gen: usb::camera()?.gen })
}

/// The shape it is to have: the last one chosen, or the first there is.
pub fn shape() -> Option<Shape> {
    let c = usb::camera()?;
    if cam().shape.is_none_or(|s| s.gen != c.gen) && cam().owner.is_none() {
        let m = c.modes().next()?;
        cam().shape = shape_of(&m, m.usual);
    }
    cam().shape.filter(|s| s.gen == c.gen)
}

/// The nearest to what is asked for that it has.
pub fn near(kind: Kind, w: u32, h: u32, time: Option<u32>) -> Option<Shape> {
    let far = |m: &Mode| (m.w as u32).abs_diff(w) as u64 + (m.h as u32).abs_diff(h) as u64;
    let has = modes().any(|m| m.kind == kind);
    let m = modes().filter(|m| !has || m.kind == kind).min_by_key(far)?;
    shape_of(&m, time.unwrap_or(m.usual))
}

/// `who` has it, or no one: the only one who may change anything.
pub fn free_for(who: Owner) -> bool {
    cam().owner.is_none_or(|o| o == who)
}

/// Gives `who` the camera, with `n` places for pictures of `shape`. How many
/// there are.
pub fn take(who: Owner, n: usize) -> Option<usize> {
    let shape = shape().filter(|_| free_for(who))?;
    let_go();
    let size = (shape.bytes() as u64).next_multiple_of(PAGE);
    let c = cam();
    for b in c.bufs.iter_mut().take(n) {
        let Ok((mem, gen)) = memfd::new_unnamed(size) else { break };
        memfd::keep(mem, gen);
        // All of it now: the timer cannot wait for memory.
        if !(0..size / PAGE).all(|n| memfd::frame(mem, gen, n, true).is_some()) {
            memfd::drop(mem, gen);
            break;
        }
        *b = Some(Picture { mem: (mem, gen), state: State::Free, mapped: false, used: 0, seq: 0, at: 0, turn: 0 });
    }
    let n = c.bufs.iter().flatten().count();
    c.owner = (n > 0).then_some(who);
    (n > 0).then_some(n)
}

/// No one has the camera any more.
pub fn let_go() {
    stop();
    let c = cam();
    for b in c.bufs.iter_mut() {
        if let Some(b) = b.take() {
            memfd::drop(b.mem.0, b.mem.1);
            crate::lx::io::dirty();
        }
    }
    c.owner = None;
    c.failed = false;
}

/// It is off at once, and what it had is forgotten.
pub fn stop() {
    let c = cam();
    c.wants = false;
    off();
    for b in c.bufs.iter_mut().flatten() {
        b.state = State::Free;
    }
}

fn off() {
    let c = cam();
    if c.runs {
        usb::stop_camera();
        c.runs = false;
        c.sign = sched::now_ms() + SIGN_MS;
        let _ = writeln!(crate::serial::Serial, "camera: off");
    }
    c.filling = None;
}

/// The program that has it wants pictures, and may see them.
pub fn go() {
    let c = cam();
    (c.wants, c.failed, c.tries, c.again, c.seq) = (true, false, 0, 0, 0);
}

pub fn queue(i: usize) -> bool {
    let c = cam();
    c.turn = c.turn.wrapping_add(1);
    let Some(b) = c.bufs.get_mut(i).and_then(|b| b.as_mut()).filter(|b| b.state == State::Free) else { return false };
    (b.state, b.turn) = (State::Queued, c.turn);
    true
}

/// The oldest picture there is: its place, which is the program's again.
pub fn next() -> Option<usize> {
    let c = cam();
    let i = (0..BUFS).filter(|&i| c.bufs[i].is_some_and(|b| b.state == State::Done)).min_by_key(|&i| c.bufs[i].map_or(0, |b| b.seq))?;
    c.bufs[i].as_mut()?.state = State::Free;
    Some(i)
}

/// Who has it ended: a program of arcane's, by its task.
pub fn ended(task: u32) {
    if cam().owner == Some(Owner::Task(task)) {
        let_go();
    }
}

/// The Linux program closed the file that had it.
pub fn sweep(open: Option<u32>) {
    if matches!(cam().owner, Some(Owner::File(o)) if open != Some(o)) {
        let_go();
    }
}

pub fn file() -> Option<u32> {
    match cam().owner {
        Some(Owner::File(o)) => Some(o),
        _ => None,
    }
}

/// `b` into the picture `mem`, from byte `at` on.
fn put((mem, gen): (u8, u16), at: u32, b: &[u8]) {
    let mut at = at as u64;
    let mut b = b;
    while !b.is_empty() {
        let n = ((PAGE - at % PAGE) as usize).min(b.len());
        let Some(f) = memfd::frame(mem, gen, at / PAGE, false) else { return };
        // SAFETY: inside a frame of the picture's; `b` is the driver's memory.
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), process::frame_ptr(f).add((at % PAGE) as usize), n) };
        (at, b) = (at + n as u64, &b[n..]);
    }
}

/// From the driver: a part of a picture. With no place for it, it is lost.
fn part(p: Part) {
    let c = cam();
    match p {
        Part::Bytes(at, b) => {
            if at == 0 && c.filling.is_none() {
                let queued = |i: &usize| c.bufs[*i].is_some_and(|b| b.state == State::Queued);
                c.filling = (0..BUFS).filter(queued).min_by_key(|&i| c.bufs[i].map_or(0, |b| b.turn));
            }
            if let Some(b2) = c.filling.and_then(|i| c.bufs[i]) {
                put(b2.mem, at, b);
            }
        }
        Part::Whole(n) => {
            c.seq += 1;
            // Two that came at once are not of the same time.
            c.last = crate::lx::misc::mono_ns().max(c.last + 1000);
            c.tries = 0;
            if let Some(b) = c.filling.take().and_then(|i| c.bufs[i].as_mut()) {
                (b.state, b.used, b.seq, b.at) = (State::Done, n, c.seq, c.last);
                wake();
            }
        }
    }
}

/// Every timer tick.
pub fn tick(now: u64) {
    // Whoever logs in to a text session sees no sign.
    let sign = ui::has_bar();
    if !sign && snd::listening() {
        snd::silence();
    }
    let c = cam();
    if !c.wants {
        return;
    }
    let s = c.shape.filter(|s| usb::camera().is_some_and(|u| u.gen == s.gen));
    let Some(s) = s.filter(|_| c.tries < TRIES) else {
        // Taken out, or it does not work.
        off();
        (c.wants, c.failed) = (false, true);
        return wake();
    };
    if ui::locked() || !sign {
        return off();
    }
    if !c.runs {
        if now < c.again {
            return;
        }
        c.runs = usb::start(s.format, s.frame, s.kind, s.time);
        if c.runs {
            let _ = writeln!(crate::serial::Serial, "camera: on, {}x{} {}", s.w, s.h, core::str::from_utf8(&s.kind.fourcc()).unwrap_or(""));
        }
        sched::wake_key();
    }
    if !c.runs || !usb::take(part) {
        off();
        (c.tries, c.again) = (c.tries + 1, now + AGAIN_MS);
    }
}

/// The syscall of arcane's programs, `what`: 1, it wants pictures of `a`
/// (width << 16 | height) at most; 2, the newest one, into `buf`; else, no
/// more. FAIL and what is below it say why not.
pub fn call(what: u64, a: u64, buf: Option<&mut [u8]>) -> u64 {
    const NONE: u64 = u64::MAX;
    const BUSY: u64 = u64::MAX - 1;
    const WAIT: u64 = u64::MAX - 2;
    const NO: u64 = u64::MAX - 3;
    let me = sched::current_id();
    let who = Owner::Task(me);
    match what {
        1 => {
            // By its path: only those no program can write have one.
            let name = sched::program_of(me).unwrap_or("");
            let mut path = Buf::<{ jinxed::fs::MAX_PATH }>::new();
            let named = write!(path, "/arcane/system/programs/{name}.jx").is_ok() && sched::ours();
            let Some(path) = Path::from_str(path.as_str()).filter(|_| named) else { return NO };
            let Some(m) = jinxed::usb::video::best(modes(), (a >> 16) as u32 & 0xFFFF, a as u32 & 0xFFFF) else { return NONE };
            if !free_for(who) {
                return BUSY;
            }
            match may(SEE, &path) {
                Answer::Wait => return WAIT,
                Answer::No => return NO,
                Answer::Yes => {}
            }
            let_go();
            cam().shape = shape_of(&m, jinxed::usb::video::SECOND / 30);
            let Some(n) = take(who, 3) else { return BUSY };
            (0..n).for_each(|i| {
                queue(i);
            });
            go();
            (m.kind as u64) << 32 | (m.w as u64) << 16 | m.h as u64
        }
        2 => {
            if cam().owner != Some(who) || cam().failed {
                return NONE;
            }
            // Those before the newest are for no one.
            let mut last = None;
            while let Some(i) = next() {
                last.replace(i).map(queue);
            }
            let Some(b) = last.and_then(|i| cam().bufs[i]) else { return 0 };
            let n = buf.map_or(0, |to| {
                let n = (b.used as usize).min(to.len());
                memfd::copy(b.mem.0, b.mem.1, 0, &mut to[..n], false)
            });
            last.map(queue);
            n as u64
        }
        _ => {
            ended(me);
            0
        }
    }
}
