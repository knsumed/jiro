//! Puts arcane on a disk: the EFI partition (`esp`), a new jfs with the
//! account at once, the files of the running arcane, and last the partition
//! table (`mbr`, or `gpt` past 2 TiB). One small piece per `step`, so the installer's screen
//! keeps moving.
//!
//! The order matters: the old table is erased first, and until the new one
//! is written the disk does not start
//! as an installed arcane, and its jfs never lacks the account (a jfs with no
//! account would start with no password). Files are filled after they are
//! reserved, so a stopped install can leave old sectors of the disk in one;
//! only the account's owner sees them.
//!
//! An update (`Job::update`) puts the same files on a disk that has an arcane,
//! and leaves its account, its settings and everything of the user's: each
//! file goes whole beside the old one before it takes its place, and
//! arcane-boot and jinxed come last. Stopped halfway, it can be done again.
//!
//! The source is the jfs arcane started from (the image on the USB stick);
//! arcane-boot and jinxed come from its `/arcane/system/boot`. The account file
//! of the source is never copied: the new one is written last.

use jfs::{Disk, Error, Kind, Table, Volume, MAX_PATH, SECTOR};

use crate::account::{self, Account};
use crate::{esp, gpt, mbr};

#[cfg(test)]
mod tests;

pub const EFI_PATH: &str = "/arcane/system/boot/bootx64.efi";
pub const JINXED_PATH: &str = "/arcane/system/boot/jinxed.bin";
const SYSTEM: &str = "/arcane/system";
/// A file of an update, until it is whole.
const PART: &str = "/arcane/system/update.part";
/// Bytes of a file copied per step.
pub const CHUNK: usize = 8192;
/// Sectors of the EFI partition written per step.
const ESP_BATCH: u32 = 64;
const MAX_DEPTH: usize = MAX_PATH / 2;

/// What the job is doing, in order; the installer shows one line each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Esp,
    /// The jfs and the account.
    Jfs,
    Copy,
    Table,
    /// The EFI partition, at the end of an update.
    Boot,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    Done,
    Failed(&'static str),
}

/// Why a job cannot start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    TooSmall,
    NoBootFiles,
    BootFilesTooBig,
    /// An update of a disk whose EFI partition, of the older size, is too
    /// small for this arcane-boot and jinxed.
    SmallBoot,
    /// An update of a disk with no arcane jinxed can read.
    NoArcane,
    /// An update of a disk installed before arcane had its name.
    Jiro,
    /// An update of a jfs 1: it writes its whole table in place, where a
    /// power cut could lose every file.
    OldJfs,
    /// Not enough room beside the user's files for an update.
    NoRoom,
}

/// Goes through the folders of a volume, depth first, in creation order,
/// keeping only a path and an index per level (the source is not changed
/// while the job runs).
struct Walk {
    folder: [u8; MAX_PATH],
    folder_len: usize,
    at: [u32; MAX_DEPTH],
    depth: usize,
    item: [u8; MAX_PATH],
    item_len: usize,
}

impl Walk {
    fn new() -> Walk {
        let mut w = Walk {
            folder: [0; MAX_PATH],
            folder_len: jfs::ROOT.len(),
            at: [0; MAX_DEPTH],
            depth: 1,
            item: [0; MAX_PATH],
            item_len: 0,
        };
        w.folder[..jfs::ROOT.len()].copy_from_slice(jfs::ROOT.as_bytes());
        w
    }

    fn item(&self) -> &str {
        core::str::from_utf8(&self.item[..self.item_len]).unwrap_or("")
    }

    /// The next folder or file (its path in `item`), or `None` at the end.
    fn next<S: Disk>(&mut self, src: &Volume<S>) -> Option<Kind> {
        while self.depth > 0 {
            let folder = core::str::from_utf8(&self.folder[..self.folder_len]).unwrap_or("");
            let want = self.at[self.depth - 1] as usize;
            let mut found = None;
            let mut name = [0u8; jfs::MAX_NAME];
            let mut n = 0;
            let _ = src.list(folder, |nm, kind| {
                if n == want {
                    let k = nm.len().min(name.len());
                    name[..k].copy_from_slice(&nm.as_bytes()[..k]);
                    found = Some((k, kind));
                }
                n += 1;
            });
            let Some((k, kind)) = found else {
                // Back to the parent folder.
                self.depth -= 1;
                let cut = self.folder[..self.folder_len].iter().rposition(|&b| b == b'/').unwrap_or(0);
                self.folder_len = cut;
                continue;
            };
            self.at[self.depth - 1] += 1;
            let len = self.folder_len + 1 + k;
            if len > MAX_PATH {
                continue;
            }
            self.item[..self.folder_len].copy_from_slice(&self.folder[..self.folder_len]);
            self.item[self.folder_len] = b'/';
            self.item[self.folder_len + 1..len].copy_from_slice(&name[..k]);
            self.item_len = len;
            if kind == Kind::Folder && self.depth < MAX_DEPTH {
                self.folder[..len].copy_from_slice(&self.item[..len]);
                self.folder_len = len;
                self.at[self.depth] = 0;
                self.depth += 1;
            }
            return Some(kind);
        }
        None
    }

    /// Leaves out what is in the folder `next` just gave.
    fn skip(&mut self) {
        if self.folder[..self.folder_len] == self.item[..self.item_len] {
            self.depth -= 1;
            self.folder_len = self.item[..self.item_len].iter().rposition(|&b| b == b'/').unwrap_or(0);
        }
    }
}

fn skipped(path: &str) -> bool {
    crate::fs::is_private(path)
}

/// Whether an update puts `path` in `v`: arcane's own files, not the
/// settings `v` has; the services if it had no folder for them.
fn updated<T: Disk>(path: &str, services: bool, v: &Volume<T>) -> bool {
    let Some(name) = path.strip_prefix("/arcane/system/") else {
        let users = matches!(path, "/arcane/linux/etc/passwd" | "/arcane/linux/etc/group") && v.info(path).is_ok();
        return (path.starts_with("/arcane/linux/") || path == "/arcane/linux") && !users;
    };
    // One the user deleted does not come back.
    if name.starts_with("services/") {
        return services;
    }
    let setting = name.ends_with(".txt") && !name.contains('/') && !matches!(name, "about.txt" | "version.txt");
    !skipped(path) && !(setting && v.info(path).is_ok())
}

/// Whether `v` has something of the user's where arcane has a `kind`: a file
/// for a folder, say. It stays.
fn in_the_way<T: Disk>(path: &str, kind: Kind, v: &Volume<T>) -> bool {
    v.info(path).is_ok_and(|i| match kind {
        Kind::File => i.kind == Kind::Folder,
        _ => i.kind != kind,
    })
}

/// The sizes of arcane-boot and jinxed in `src`, for an EFI partition of
/// `sectors` on a disk of blocks of `512 << shift` bytes.
fn boot_files<S: Disk>(src: &Volume<S>, sectors: u32, shift: u8) -> Result<esp::Files, Refused> {
    let size = |p| match src.info(p) {
        Ok(i) if i.kind == Kind::File && i.size > 0 => Ok(i.size),
        _ => Err(Refused::NoBootFiles),
    };
    let files = esp::Files { sectors, efi_len: size(EFI_PATH)?, jinxed_len: size(JINXED_PATH)?, shift };
    match files.fit() {
        true => Ok(files),
        false if sectors == mbr::OLD_ESP_SECTORS => Err(Refused::SmallBoot),
        false => Err(Refused::BootFilesTooBig),
    }
}

pub struct Job<'t, W: Disk, T: Disk> {
    whole: W,
    target: Option<(T, &'t mut Table)>,
    vol: Option<Volume<'t, T>>,
    /// The new account; None for an update.
    account: Option<Account>,
    /// An update that puts the services too.
    services: bool,
    files: esp::Files,
    phase: Phase,
    state: State,
    esp_next: u32,
    esp_end: u32,
    walk: Walk,
    /// The file being copied: its size and how much is done.
    copying: Option<(u32, u32)>,
    done: u64,
    total: u64,
    files_done: u32,
    files_total: u32,
    buf: [u8; CHUNK],
}

fn sectors_of(bytes: u32) -> u64 {
    (bytes as u64).div_ceil(SECTOR as u64)
}

fn why(e: Error) -> &'static str {
    match e {
        Error::Io => lang::key!("cannot write the disk"),
        Error::DiskFull => lang::key!("the disk is full"),
        Error::TableFull => lang::key!("too many files"),
        _ => lang::key!("cannot copy the files"),
    }
}

impl<'t, W: Disk, T: Disk> Job<'t, W, T> {
    /// A job writing `whole` (the disk) whose jfs partition is `target`
    /// (from `mbr::jfs_start` to `gpt::jfs_end`), with the files of `src`.
    pub fn new<S: Disk>(
        whole: W,
        target: T,
        table: &'t mut Table,
        account: Account,
        src: &Volume<S>,
    ) -> Result<Self, Refused> {
        if whole.sectors() < mbr::MIN_SECTORS as u64 {
            return Err(Refused::TooSmall);
        }
        let shift = whole.block_shift();
        let files = boot_files(src, mbr::jfs_start(shift) - mbr::ESP_START, shift)?;
        let esp_end = esp::used(&files);
        // Count what will be copied, for the bar.
        let (mut total, mut files_total) = (esp_end as u64 + 3, 0);
        let mut w = Walk::new();
        while let Some(kind) = w.next(src) {
            let p = w.item();
            match kind {
                Kind::Folder => total += 1,
                Kind::File if !skipped(p) => {
                    total += 1 + src.info(p).map(|i| sectors_of(i.size)).unwrap_or(0);
                    files_total += 1;
                }
                Kind::File => {}
                Kind::Link => total += 1,
            }
        }
        // Said now, not once the disk is erased.
        let jfs = target.sectors();
        if total - esp_end as u64 + jfs::default_table(jfs) as u64 > jfs {
            return Err(Refused::TooSmall);
        }
        Ok(Job {
            whole,
            target: Some((target, table)),
            vol: None,
            account: Some(account),
            services: true,
            files,
            phase: Phase::Esp,
            state: State::Working,
            esp_next: 0,
            esp_end,
            walk: Walk::new(),
            copying: None,
            done: 0,
            total,
            files_done: 0,
            files_total,
            buf: [0; CHUNK],
        })
    }

    /// A job putting arcane's files of `src` on `whole`, whose jfs partition
    /// `target` has an arcane: what is the user's stays.
    pub fn update<S: Disk>(mut whole: W, target: T, table: &'t mut Table, src: &Volume<S>) -> Result<Self, Refused> {
        let shift = whole.block_shift();
        let esp_sectors = gpt::esp_sectors(&mut whole).ok_or(Refused::NoArcane)?;
        let files = boot_files(src, esp_sectors, shift)?;
        let mut v = Volume::mount(target, table).map_err(|e| if e == Error::OldRoot { Refused::Jiro } else { Refused::NoArcane })?;
        if !v.info(account::PATH).is_ok_and(|i| i.kind == Kind::File) {
            return Err(Refused::NoArcane);
        }
        if v.version() == 1 {
            return Err(Refused::OldJfs);
        }
        // Left by an update stopped halfway.
        let _ = v.delete(PART);
        let esp_end = esp::used(&files);
        let (mut total, mut files_total) = (esp_end as u64, 0);
        // Room for what grows, and for the biggest file beside the old one.
        let (mut more, mut biggest, mut new) = (0, 0, 0);
        let mut w = Walk::new();
        let services = v.info("/arcane/system/services").is_err();
        while let Some(kind) = w.next(src) {
            let p = w.item();
            if !updated(p, services, &v) {
                continue;
            }
            if in_the_way(p, kind, &v) {
                w.skip();
                continue;
            }
            total += 1;
            new += v.info(p).is_err() as usize;
            if kind == Kind::File {
                let n = src.info(p).map_or(0, |i| sectors_of(i.size));
                total += n;
                more += n.saturating_sub(v.info(p).map_or(0, |i| sectors_of(i.size)));
                biggest = n.max(biggest);
                files_total += 1;
            } else if kind == Kind::Link {
                more += 1;
            }
        }
        // shortcut: free sectors that are not in a row count too, so on a
        // disk in many pieces it can still stop, and say the disk is full
        // (or that there are too many files, on a disk with a small table).
        let u = v.usage();
        let entries = (u.files + u.folders) as usize + new + 1;
        if more + biggest > u.sectors - u.used || entries > v.max_entries() {
            return Err(Refused::NoRoom);
        }
        Ok(Job {
            whole,
            target: None,
            vol: Some(v),
            account: None,
            services,
            files,
            phase: Phase::Copy,
            state: State::Working,
            esp_next: 0,
            esp_end,
            walk: Walk::new(),
            copying: None,
            done: 0,
            total,
            files_done: 0,
            files_total,
            buf: [0; CHUNK],
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// (done, total), in sectors more or less.
    pub fn progress(&self) -> (u64, u64) {
        (self.done.min(self.total), self.total)
    }

    /// (copied, to copy) files.
    pub fn files(&self) -> (u32, u32) {
        (self.files_done, self.files_total)
    }

    /// Does the next piece. Nothing once done or failed.
    pub fn step<S: Disk>(&mut self, src: &mut Volume<S>) -> State {
        if self.state == State::Working {
            if let Err(e) = self.next(src) {
                self.state = State::Failed(e);
            }
        }
        self.state
    }

    fn next<S: Disk>(&mut self, src: &mut Volume<S>) -> Result<(), &'static str> {
        match self.phase {
            Phase::Esp | Phase::Boot => {
                // The table of an arcane that was here, first: its files may
                // be where the new ones go.
                if self.phase == Phase::Esp && self.esp_next == 0 {
                    self.whole.write(0, &[0; SECTOR]).map_err(why)?;
                    self.whole.flush().map_err(why)?;
                }
                let end = (self.esp_next + ESP_BATCH).min(self.esp_end);
                for lba in self.esp_next..end {
                    let mut failed = None;
                    let s = esp::sector(lba, &self.files, &mut |file, offset, out| {
                        let path = if file == esp::File::Efi { EFI_PATH } else { JINXED_PATH };
                        if let Err(e) = src.read(path, offset, out) {
                            failed = Some(e);
                        }
                    });
                    if let Some(e) = failed {
                        return Err(why(e));
                    }
                    // Many at a time: one by one is slow on most disks.
                    let at = (lba - self.esp_next) as usize % (CHUNK / SECTOR);
                    self.buf[at * SECTOR..][..SECTOR].copy_from_slice(&s);
                    if (at + 1) * SECTOR == CHUNK || lba + 1 == end {
                        self.whole.write_many((mbr::ESP_START + lba) as u64 - at as u64, &self.buf[..(at + 1) * SECTOR]).map_err(why)?;
                    }
                }
                self.done += (end - self.esp_next) as u64;
                self.esp_next = end;
                if end == self.esp_end {
                    self.whole.flush().map_err(why)?;
                    // Last, once the disk starts an arcane that can read it:
                    // room for as many files as a new disk has. Without it
                    // (a full disk) it works as before.
                    if let (Phase::Boot, Some(v)) = (self.phase, self.vol.as_mut()) {
                        let sectors = v.usage().sectors;
                        let _ = v.grow(jfs::default_table(sectors));
                    }
                    self.phase = if self.phase == Phase::Esp { Phase::Jfs } else { Phase::Done };
                }
            }
            Phase::Jfs => {
                let (t, table) = self.target.take().ok_or(lang::key!("cannot write jfs"))?;
                let account = self.account.as_ref().ok_or(lang::key!("cannot write jfs"))?;
                let mut v = Volume::format(t, table).map_err(why)?;
                v.make_folder(SYSTEM).map_err(why)?;
                let mut text = [0u8; account::FILE_MAX];
                let n = account::write(account, &mut text);
                v.write(account::PATH, &text[..n]).map_err(why)?;
                self.vol = Some(v);
                self.done += 2;
                self.phase = Phase::Copy;
            }
            Phase::Copy => self.copy(src)?,
            Phase::Table => {
                let v = self.vol.as_mut().ok_or(lang::key!("cannot write jfs"))?;
                v.disk().flush().map_err(why)?;
                let sectors = self.whole.sectors();
                if gpt::needed(sectors) {
                    let account = self.account.as_ref().ok_or(lang::key!("cannot write jfs"))?;
                    gpt::write(&mut self.whole, &account.salt).map_err(why)?;
                } else {
                    let t = mbr::table(sectors, self.whole.block_shift());
                    self.whole.write(0, &t).map_err(why)?;
                    self.whole.flush().map_err(why)?;
                }
                self.done += 1;
                self.phase = Phase::Done;
                self.state = State::Done;
            }
            Phase::Done => self.state = State::Done,
        }
        Ok(())
    }

    fn copy<S: Disk>(&mut self, src: &mut Volume<S>) -> Result<(), &'static str> {
        let v = self.vol.as_mut().ok_or(lang::key!("cannot write jfs"))?;
        let update = self.account.is_none();
        if let Some((size, at)) = self.copying {
            let path = self.walk.item();
            let n = CHUNK.min((size - at) as usize);
            let got = src.read(path, at, &mut self.buf[..n]).map_err(why)?;
            if got != n {
                return Err(lang::key!("cannot copy the files"));
            }
            v.put(if update { PART } else { path }, at, &self.buf[..n]).map_err(why)?;
            self.done += sectors_of(n as u32);
            let at = at + n as u32;
            self.copying = if at < size { Some((size, at)) } else { None };
            if self.copying.is_none() {
                if update {
                    in_place(v, path)?;
                }
                self.files_done += 1;
            }
            return Ok(());
        }
        let next = self.walk.next(src);
        if let (true, Some(kind)) = (update, next) {
            let p = self.walk.item();
            if !updated(p, self.services, v) {
                return Ok(());
            }
            if in_the_way(p, kind, v) {
                self.walk.skip();
                return Ok(());
            }
        }
        match next {
            None if update => {
                v.sync().map_err(why)?;
                self.phase = Phase::Boot;
            }
            None => self.phase = Phase::Table,
            Some(Kind::Folder) => {
                match v.make_folder(self.walk.item()) {
                    Ok(()) | Err(Error::Exists) => {}
                    Err(e) => return Err(why(e)),
                }
                self.done += 1;
            }
            Some(Kind::Link) => {
                // A link is short: copied in one step.
                let path = self.walk.item();
                let mut to = [0u8; jfs::MAX_PATH];
                let n = src.read(path, 0, &mut to).map_err(why)?;
                if update && v.info(path).is_ok() {
                    v.delete(path).map_err(why)?;
                }
                v.make_link(path, &to[..n]).map_err(why)?;
                self.done += 1;
            }
            Some(Kind::File) => {
                let path = self.walk.item();
                if skipped(path) {
                    return Ok(());
                }
                let size = src.info(path).map_err(why)?.size;
                v.reserve(if update { PART } else { path }, size).map_err(why)?;
                self.done += 1;
                if size > 0 {
                    self.copying = Some((size, 0));
                } else {
                    if update {
                        in_place(v, path)?;
                    }
                    self.files_done += 1;
                }
            }
        }
        Ok(())
    }

    /// The disk, once the job is over (to restart from it, say).
    pub fn into_parts(self) -> (W, Option<Volume<'t, T>>) {
        (self.whole, self.vol)
    }
}

/// The file of an update, now whole, becomes `path`.
fn in_place<T: Disk>(v: &mut Volume<T>, path: &str) -> Result<(), &'static str> {
    match v.info(path) {
        Ok(_) => v.replace(PART, path),
        Err(_) => v.rename(PART, path),
    }
    .map_err(why)
}

/// "about N min left" from the time spent so far, once there is enough
/// done to tell.
pub fn minutes_left(elapsed_ms: u64, done: u64, total: u64) -> Option<u64> {
    if done == 0 || elapsed_ms < 2000 || done >= total {
        return None;
    }
    let left_ms = elapsed_ms.saturating_mul(total - done) / done;
    Some(left_ms.div_ceil(60_000).max(1))
}
