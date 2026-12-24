//! Folders: a tree of blocks of names in order, without case; its root is
//! in the folder's record. Each entry of a block may lead to a block with
//! the names that come before it.

use super::*;
use core::cmp::Ordering;

/// Bytes a block has at most: every NTFS there is uses this many.
pub const BLOCK: usize = 4096;
/// Blocks from the root to the last ones, at most.
const DEPTH: usize = 12;
/// Blocks of one folder looked at (about 7 million names), whatever it
/// says it has.
pub const BLOCKS: usize = 1 << 18;

/// A folder, to be looked into.
#[derive(Clone, Copy)]
pub struct Dir {
    n: u32,
    root: Stream,
    blocks: Option<Stream>,
    /// Bytes a block.
    block: usize,
    /// What a block's number counts, in bytes.
    step: u32,
    /// All of it is to be read: the blocks that follow one are read with it.
    all: bool,
}

/// A name in a folder.
#[derive(Clone, Copy)]
pub struct Key {
    /// The file it names.
    pub reference: u64,
    pub folder: bool,
    name: [u16; 255],
    len: usize,
    shown: bool,
}

impl Key {
    pub fn name(&self) -> &[u16] {
        &self.name[..self.len]
    }
}

/// An entry of a block.
struct Item {
    /// Where the next one is.
    next: usize,
    /// The block with the names before this one.
    below: Option<u32>,
    /// None for the last one, which has no name.
    key: Option<Key>,
}

/// Attributes of a file, as its name in its folder has them.
const HAS_TAG: u32 = 0x400;
const IS_FOLDER: u32 = 0x1000_0000;
/// In a tag: a link, to a file or folder.
const IS_LINK: u32 = 0x2000_0000;
/// The kind of a name that is only the short DOS one.
const DOS: u8 = 2;

impl<S: Sectors> Ntfs<'_, S> {
    pub(super) fn dir(&mut self, n: u32) -> Result<Dir, Error> {
        let root = self.open(n, INDEX_ROOT)?.ok_or(Error::Broken)?;
        let blocks = self.open(n, INDEX_BLOCKS)?;
        let mut head = [0; 16];
        self.read_at(&root, 0, &mut head)?;
        let block = u32_at(&head, 8);
        // Of names ($FILE_NAME, 0x30), in their order (1).
        if u32_at(&head, 0) != 0x30 || u32_at(&head, 4) != 1 || !(SECTOR as u32..=BLOCK as u32).contains(&block) || !block.is_power_of_two() {
            return Err(Error::Broken);
        }
        let step = if self.l.cluster <= block { self.l.cluster } else { SECTOR as u32 };
        Ok(Dir { n, root, blocks, block: block as usize, step, all: false })
    }

    /// The entry at byte `at` of the entries of `dir`'s block `vcn`, or of
    /// its root.
    fn item(&mut self, dir: &Dir, vcn: Option<u32>, at: usize) -> Result<Item, Error> {
        let node: &[u8] = match (vcn, dir.root.at) {
            (Some(vcn), _) => {
                let i = self.block(dir, vcn)?;
                &self.m.blocks[i][24..dir.block]
            }
            (None, At::Record(n, from, len)) => {
                let i = self.record(n)?;
                &self.m.records[i][from + 16..from + len]
            }
            _ => return Err(Error::Broken),
        };
        // The header of the entries: where they start and end.
        let b = node.get(..16).ok_or(Error::Broken)?;
        let entries = node.get(u32_at(b, 0) as usize..u32_at(b, 4) as usize).ok_or(Error::Broken)?;
        let e = entries.get(at..).filter(|e| e.len() >= 16).ok_or(Error::Broken)?;
        let (len, flags) = (u16_at(e, 8) as usize, u16_at(e, 12));
        let has_below = flags & 1 != 0;
        if len < 16 + 8 * has_below as usize || len > e.len() {
            return Err(Error::Broken);
        }
        let e = &e[..len];
        let below = if has_below { Some(u32::try_from(u64_at(e, len - 8)).map_err(|_| Error::Broken)?) } else { None };
        if flags & 2 != 0 {
            return Ok(Item { next: at + len, below, key: None });
        }
        // The file's name attribute: 64 bytes, the letters it has, its kind.
        let k = &e[16..];
        if k.len() < 66 || 66 + 2 * k[64] as usize > k.len() {
            return Err(Error::Broken);
        }
        // A link is not a folder: what goes through all folders would go
        // round. Its tag has bit 29; OneDrive's folders have one without.
        let (attributes, tag) = (u32_at(k, 56), u32_at(k, 60));
        let link = attributes & HAS_TAG != 0 && (tag == 0 || tag & IS_LINK != 0);
        let mut key = Key {
            reference: u64_at(e, 0),
            folder: attributes & IS_FOLDER != 0 && !link,
            name: [0; 255],
            len: k[64] as usize,
            shown: k[65] != DOS && record_of(u64_at(e, 0)).is_ok_and(|n| n >= FIRST_USER),
        };
        for (u, b) in key.name.iter_mut().zip(k[66..].chunks_exact(2)).take(key.len) {
            *u = u16_at(b, 0);
        }
        Ok(Item { next: at + len, below, key: Some(key) })
    }

    /// Block `vcn` of `dir`: its place in `m.blocks`.
    fn block(&mut self, dir: &Dir, vcn: u32) -> Result<usize, Error> {
        let (i, kept) = self.blocks.place((dir.n, vcn));
        if kept {
            return Ok(i);
        }
        let (s, pos) = (dir.blocks.ok_or(Error::Broken)?, vcn as u64 * dir.step as u64);
        let end = s.size.min(s.written);
        if pos + dir.block as u64 > end {
            return Err(Error::Broken);
        }
        let ahead = |of: Option<(u32, u64, usize)>| {
            of.filter(|&(n, from, len)| n == dir.n && from <= pos && pos + dir.block as u64 <= from + len as u64).map(|a| (pos - a.1) as usize)
        };
        if dir.all && ahead(self.ahead_of).is_none() {
            self.ahead_of = None;
            self.load_runs(&s, pos)?;
            let b = &mut self.m.packed[..(end - pos).min(UNIT_MAX as u64) as usize];
            self.ahead_of = Some((dir.n, pos, piece(&mut self.disk, self.l.cluster, &self.m.runs, pos, b)?));
        }
        let mut done = 0;
        if let Some(at) = ahead(self.ahead_of) {
            self.m.blocks[i][..dir.block].copy_from_slice(&self.m.packed[at..at + dir.block]);
            done = dir.block;
        }
        while done < dir.block {
            // (Two records may each tell of a part of it.)
            self.load_runs(&s, pos + done as u64)?;
            let b = &mut self.m.blocks[i][done..dir.block];
            done += piece(&mut self.disk, self.l.cluster, &self.m.runs, pos + done as u64, b)?;
        }
        let b = &mut self.m.blocks[i][..dir.block];
        fixup(b, b"INDX")?;
        if u64_at(b, 16) != vcn as u64 {
            return Err(Error::Broken);
        }
        self.blocks.set(i, (dir.n, vcn));
        Ok(i)
    }

    /// The order of names `a` and `b`: without case, then with it; and
    /// whether they are the same without.
    fn order(&self, a: impl Iterator<Item = u16> + Clone, b: &[u16]) -> (Ordering, bool) {
        let up = |u: u16| self.m.upcase[u as usize];
        let fold = a.clone().map(up).cmp(b.iter().map(|&u| up(u)));
        (fold.then_with(|| a.cmp(b.iter().copied())), fold == Ordering::Equal)
    }

    /// What is named `name` in `dir`: whatever its case, but first the one
    /// with that very name (Linux makes names that only case tells apart).
    pub(super) fn child(&mut self, dir: &Dir, name: &str) -> Result<Option<Key>, Error> {
        let (mut vcn, mut like) = (None, None);
        for _ in 0..DEPTH {
            let mut at = 0;
            let below = loop {
                let item = self.item(dir, vcn, at)?;
                let Some(key) = item.key else { break item.below };
                let (order, same) = self.order(name.encode_utf16(), key.name());
                if same && key.shown {
                    like = Some(key);
                    if order == Ordering::Equal {
                        return Ok(like);
                    }
                }
                if order == Ordering::Less {
                    break item.below;
                }
                at = item.next;
            };
            match below {
                Some(b) => vcn = Some(b),
                None => return Ok(like),
            }
        }
        Err(Error::Broken)
    }

    /// Calls `f(name, is_folder)` for each thing in folder `path`, in the
    /// order of the names. One may be longer than a path can be: what
    /// copies the folder is to know of it.
    pub fn list(&mut self, path: &str, f: &mut dyn FnMut(&str, bool)) -> Result<(), Error> {
        let e = self.find(path)?;
        if !e.folder {
            return Err(Error::NotAFolder);
        }
        let dir = Dir { all: true, ..self.dir(e.n)? };
        self.m.seen.fill(0);
        // The blocks from the root to where it is: which, the byte the next
        // entry is at, and whether what is below that one is done.
        let mut way = [(None, 0, false); DEPTH];
        let mut depth = 0;
        loop {
            let (vcn, at, done) = way[depth];
            let item = self.item(&dir, vcn, at)?;
            if let (Some(below), false) = (item.below, done) {
                // Each block is come to once: else its names would come
                // again, and again those of the blocks below.
                let at = below as usize * dir.step as usize;
                let (i, bit) = (at / dir.block, 1 << (at / dir.block % 64));
                if depth + 1 == DEPTH || at % dir.block != 0 || i >= BLOCKS || self.m.seen[i / 64] & bit != 0 {
                    return Err(Error::Broken);
                }
                self.m.seen[i / 64] |= bit;
                way[depth].2 = true;
                depth += 1;
                way[depth] = (Some(below), 0, false);
                continue;
            }
            let Some(key) = item.key else {
                if depth == 0 {
                    return Ok(());
                }
                depth -= 1;
                continue;
            };
            way[depth] = (vcn, item.next, false);
            let mut text = [0; 3 * 255];
            let Some(n) = crate::fat::utf8(key.name(), &mut text).filter(|_| key.shown) else { continue };
            match core::str::from_utf8(&text[..n]) {
                Err(_) | Ok("." | "..") => {}
                Ok(name) => f(name, key.folder),
            }
        }
    }
}
