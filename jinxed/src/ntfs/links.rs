//! Paths, and the links on them (reparse points): Windows' symbolic links
//! and junctions, followed when they lead to somewhere on the volume. A
//! path with a drive's letter is looked for on this one, as only Windows
//! knows which volume it called `C:`.

use super::*;

/// Folders in a folder, at most.
const DEPTH: usize = 64;
/// Links on the way, at most: they may lead to each other, and each takes
/// some of jinxed's stack.
const HOPS: u32 = 5;
/// Names on the way in all, those that links say too, at most: a link may
/// name many others, each of which names many.
const NAMES: u32 = 1024;
/// Bytes of where a link leads to, at most: Windows' own limit, and more.
pub const TEXT_MAX: usize = 512;

/// Reparse tags.
const SYMLINK: u32 = 0xA000_000C;
const JUNCTION: u32 = 0xA000_0003;
/// Files kept by OneDrive and the like: 16 tags that differ in one digit.
const CLOUD: u32 = 0x9000_001A;
/// Attributes of a file whose bytes are not on the disk.
const ELSEWHERE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;

/// The way to a file: the folders from the root, and itself.
pub struct Way {
    at: [(u32, bool); DEPTH],
    n: usize,
    /// Names gone along so far.
    names: u32,
    /// The link the last name is, if it is one.
    pub link: Option<u32>,
}

impl Way {
    pub fn root() -> Way {
        let mut w = Way { at: [(0, false); DEPTH], n: 0, names: 0, link: None };
        w.at[0] = (ROOT, true);
        w
    }

    /// Where it leads to: its record, and whether it is a folder.
    pub fn here(&self) -> (u32, bool) {
        self.at[self.n]
    }

    /// One further. A folder may not hold one it is in.
    fn push(&mut self, n: u32, folder: bool) -> Result<(), Error> {
        if self.n + 1 == DEPTH || self.at[..=self.n].iter().any(|a| a.0 == n) {
            return Err(Error::Broken);
        }
        self.n += 1;
        self.at[self.n] = (n, folder);
        Ok(())
    }
}

/// Where a link leads to, as it says.
struct Target {
    text: [u8; TEXT_MAX],
    len: usize,
    /// From the link's folder, not from a volume's root.
    relative: bool,
}

impl<S: Sectors> Ntfs<'_, S> {
    /// Goes along `names` from where `way` is, `hops` links being on the
    /// way already. A last name that is a link to somewhere jinxed does not
    /// find is the link itself.
    pub(super) fn walk<'p>(&mut self, way: &mut Way, names: impl Iterator<Item = &'p str>, hops: u32) -> Result<(), Error> {
        let mut names = names.filter(|n| !n.is_empty()).peekable();
        while let Some(name) = names.next() {
            way.names += 1;
            if way.names > NAMES {
                return Err(Error::NotFound);
            }
            way.link = None;
            let (n, folder) = way.here();
            if !folder {
                return Err(Error::NotAFolder);
            }
            // Only links have these.
            if name == "." {
                continue;
            }
            if name == ".." {
                way.n = way.n.saturating_sub(1);
                continue;
            }
            let dir = self.dir(n)?;
            let key = self.child(&dir, name)?.ok_or(Error::NotFound)?.reference;
            let (n, folder) = self.thing(key)?;
            if !matches!(self.tag(n)?, Some(SYMLINK | JUNCTION)) {
                way.push(n, folder)?;
                continue;
            }
            let from = way.n;
            match self.follow(way, n, hops) {
                Err(Error::Io) => return Err(Error::Io),
                // Only the first path's own last name: a link to a link
                // that leads nowhere leads nowhere.
                Err(_) if hops == 0 && names.peek().is_none() => {
                    way.n = from;
                    way.push(n, false)?;
                }
                r => r?,
            }
            way.link = Some(n);
        }
        Ok(())
    }

    /// Goes from link `n`, in the folder where `way` is, to where it leads.
    fn follow(&mut self, way: &mut Way, n: u32, hops: u32) -> Result<(), Error> {
        if hops == HOPS {
            return Err(Error::NotFound);
        }
        let t = self.target(n)?;
        let text = core::str::from_utf8(&t.text[..t.len]).map_err(|_| Error::Broken)?;
        let path = match text.as_bytes() {
            _ if t.relative => text,
            [b'A'..=b'Z' | b'a'..=b'z', b':', ..] => &text[2..],
            // A share, or a volume by its number.
            _ => return Err(Error::NotFound),
        };
        if !t.relative || path.starts_with('\\') {
            way.n = 0;
        }
        self.walk(way, path.split(['\\', '/']), hops + 1)
    }

    /// The path link `n` leads to.
    fn target(&mut self, n: u32) -> Result<Target, Error> {
        let s = self.open(n, REPARSE)?.ok_or(Error::Broken)?;
        // The tag, a length, where the path is among those that follow and
        // its length, the same of the one to show; a link's flags.
        let mut head = [0; 20];
        self.read_at(&s, 0, &mut head)?;
        let link = u32_at(&head, 0) == SYMLINK;
        let (at, len) = (u16_at(&head, 8) as u64, u16_at(&head, 10) as usize);
        let mut b = [0; 2 * TEXT_MAX];
        let b = b.get_mut(..len).ok_or(Error::Broken)?;
        self.read_at(&s, if link { 20 } else { 16 } + at, b)?;
        // `\??\` stands before a full path: not for people to read.
        let units = b.chunks_exact(2).map(|c| u16_at(c, 0));
        let skip = if units.clone().take(4).eq("\\??\\".encode_utf16()) { 4 } else { 0 };
        let mut t = Target { text: [0; TEXT_MAX], len: 0, relative: link && u32_at(&head, 16) & 1 != 0 };
        for c in char::decode_utf16(units.skip(skip)) {
            let c = c.unwrap_or('?');
            let to = t.text.get_mut(t.len..t.len + c.len_utf8()).ok_or(Error::Broken)?;
            c.encode_utf8(to);
            t.len += c.len_utf8();
        }
        Ok(t)
    }

    /// What link `n` leads to, into `out`: its length.
    pub(super) fn link_text(&mut self, n: u32, out: &mut [u8; TEXT_MAX]) -> Result<usize, Error> {
        let t = self.target(n)?;
        *out = t.text;
        Ok(t.len)
    }

    fn tag(&mut self, n: u32) -> Result<Option<u32>, Error> {
        let Some(s) = self.open(n, REPARSE)? else { return Ok(None) };
        let mut tag = [0; 4];
        self.read_at(&s, 0, &mut tag)?;
        Ok(Some(u32::from_le_bytes(tag)))
    }

    /// Whether the bytes of file `n` are what its data attribute holds: not
    /// for those that Windows packed another way (its own programs) or that
    /// are only in the cloud. These would read as zeros.
    pub(super) fn readable(&mut self, n: u32) -> Result<bool, Error> {
        match self.tag(n)? {
            None => Ok(true),
            Some(t) if t & !0xF000 == CLOUD => {
                let s = self.open(n, STANDARD)?.ok_or(Error::Broken)?;
                let mut attributes = [0; 4];
                self.read_at(&s, 32, &mut attributes)?;
                Ok(u32::from_le_bytes(attributes) & ELSEWHERE == 0)
            }
            Some(_) => Ok(false),
        }
    }
}
