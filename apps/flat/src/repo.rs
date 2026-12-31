//! A Flatpak repository (OSTree's `archive-z2`), and what is installed
//! from it in `/arcane/flat`:
//!
//! ```text
//! app/ID/active                  the commit in use, in hex, then its date
//! app/ID/COMMIT/files, metadata  its files (COMMIT: the first 12 digits)
//! runtime/NAME/BRANCH/...        the same
//! ```
//!
//! Trust: the repository's keys, which come with arcane, sign the summary;
//! the summary gives each name its commit's SHA-256, the commit its
//! folders', and a folder its files'. All is checked before it is written,
//! but for large files: these while they are, and nothing stays of a version
//! with a bad one.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jrt::sys::error_text;
use jinxed::image::inflate;
use jinxed::sha256::{digest, Sha256};

use crate::gv::Value;
use crate::menu;
use crate::pgp::{self, Key};
use crate::run::{locales, version};
use crate::wants;
use crate::xz;

pub const FLAT: &str = "/arcane/flat";
pub const DAMAGED: &str = "the repository sent something damaged";
pub const UNSIGNED: &str = "the repository has no signed summary";
/// The most one download may take, or give once unpacked.
const MAX: usize = 100 << 20;
/// The largest file, once unpacked: straight to the disk (`large`).
const MAX_FILE: u64 = 1 << 30;
/// The most files and folders in one application or runtime.
const MAX_THINGS: usize = 200_000;
/// Bytes written at once: jinxed does nothing else meanwhile.
const CHUNK: usize = 1 << 20;

type Hash = [u8; 32];
type Done<T> = Result<T, String>;

/// arcane, as flat uses it (the tests have another).
pub trait Host {
    /// The file at `path` in the repository; None if it has none.
    fn get(&mut self, path: &str, max: usize) -> Done<Option<Vec<u8>>>;
    fn read(&mut self, path: &str) -> Option<Vec<u8>>;
    /// A folder's things, with a `/` after folders; None if it is not one.
    fn list(&mut self, folder: &str) -> Option<Vec<String>>;
    /// Creates or replaces a file, all at once.
    fn write(&mut self, path: &str, data: &[u8]) -> bool;
    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64>;
    fn make_folder(&mut self, path: &str) -> Result<(), i64>;
    fn make_link(&mut self, path: &str, to: &str) -> Result<(), i64>;
    fn delete(&mut self, path: &str) -> Result<(), i64>;
    fn say(&mut self, line: &str);
    /// `got` of about `size` bytes are there; more comes now.
    fn at(&mut self, _got: u64, _size: u64) {}
    /// No application that runs sees anything of `folder`.
    fn unused(&mut self, _folder: &str) -> bool {
        true
    }
}

/// What a `.flatpakrepo` file says: the address and the keys.
pub fn remote(text: &str) -> Option<(&str, Vec<Key>)> {
    let value = |name| text.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
    let key = value("GPGKey=")?;
    let mut block = alloc::vec![0; key.len()];
    let n = jinxed::x509::pem::decode(key.as_bytes(), &mut block)?;
    let keys = pgp::keys(&block[..n]);
    (!keys.is_empty()).then_some((value("Url=")?, keys))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Hash> {
    let mut out = [0; 32];
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn hash(v: Option<Value>) -> Done<Hash> {
    v.and_then(|v| v.bytes.try_into().ok()).ok_or(DAMAGED.into())
}

/// The folder a static delta from nothing to `commit` is in.
fn delta(commit: &Hash) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+_";
    let mut name = String::from("deltas/");
    for i in 0..43 {
        if i == 2 {
            name.push('/');
        }
        let (at, bit) = (i * 6 / 8, i * 6 % 8);
        let two = (commit[at] as usize) << 8 | commit.get(at + 1).copied().unwrap_or(0) as usize;
        name.push(DIGITS[two >> (10 - bit) & 63] as char);
    }
    name
}

/// `runtime/NAME/x86_64/BRANCH` and the like as a folder of `/arcane/flat`.
pub fn folder(name: &str) -> Option<String> {
    let mut parts = name.split('/');
    let (kind, id, arch, branch) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if arch != "x86_64" || parts.next().is_some() || !valid(id) || !valid(branch) {
        return None;
    }
    match kind {
        "app" => Some(format!("{FLAT}/app/{id}")),
        "runtime" => Some(format!("{FLAT}/runtime/{id}/{branch}")),
        _ => None,
    }
}

/// True for a name that is one name of a path too.
pub fn valid(id: &str) -> bool {
    !id.starts_with('.') && !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The runtime an application's metadata names.
pub fn runtime_of(metadata: &str) -> Option<String> {
    metadata.lines().find_map(|l| l.strip_prefix("runtime=")).map(|r| format!("runtime/{}", r.trim()))
}

/// The summary of what the repository has for x86_64, its signature checked.
pub fn summary(host: &mut dyn Host, keys: &[Key]) -> Done<Vec<u8>> {
    // Changed between the two downloads, they do not match.
    for _ in 0..3 {
        let index = host.get("summary.idx", MAX)?.ok_or(UNSIGNED)?;
        let sigs = host.get("summary.idx.sig", MAX)?.ok_or(UNSIGNED)?;
        let sigs = Value::new("a{sv}", &sigs).get("ostree.gpgsigs", "aay");
        if !sigs.is_some_and(|s| s.iter().any(|s| pgp::signed(&index, s.bytes, keys))) {
            continue;
        }
        let ours = Value::new("(a{s(ayaaya{sv})}a{sv})", &index)
            .at(0)
            .and_then(|all| all.iter().find(|e| e.at(0).and_then(|k| k.str()) == Some("x86_64")))
            .and_then(|e| e.at(1));
        let want = hash(ours.and_then(|o| o.at(0)))?;
        let packed = host.get(&format!("summaries/{}.gz", hex(&want)), MAX)?.ok_or(DAMAGED)?;
        return gunzip(&packed).filter(|s| digest(s) == want).ok_or(DAMAGED.into());
    }
    Err(t!("the repository's signature is not good: nothing was installed").into())
}

/// Unpacks a gzip file with a plain header.
fn gunzip(b: &[u8]) -> Option<Vec<u8>> {
    let size = u32::from_le_bytes(b.get(b.len().checked_sub(4)?..)?.try_into().ok()?) as usize;
    if !b.starts_with(&[0x1F, 0x8B, 8, 0]) || size > MAX {
        return None;
    }
    inflated(b.get(10..)?, size)
}

fn inflated(b: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out = alloc::vec![0; size];
    (inflate::deflate(b.iter().copied(), &mut out) == Ok(size)).then_some(out)
}

/// The commit the summary has under a name.
pub fn commit(summary: &[u8], name: &str) -> Option<Hash> {
    hash(refs(summary).find(|(n, _)| *n == name)?.1.at(1)).ok()
}

/// The applications the summary has.
pub fn applications(summary: &[u8]) -> impl Iterator<Item = &str> {
    refs(summary).filter_map(|(name, _)| name.strip_prefix("app/")?.strip_suffix("/x86_64/stable"))
}

/// What the summary has under a name.
pub struct Entry<'a> {
    pub commit: Hash,
    /// When it was made, in seconds since 1970.
    pub date: u64,
    /// Bytes to download, about.
    pub size: u64,
    pub metadata: &'a str,
}

fn refs(summary: &[u8]) -> impl Iterator<Item = (&str, Value<'_>)> {
    let all = Value::new("(a(s(taya{sv}))a{sv})", summary).at(0);
    all.into_iter().flat_map(|a| a.iter()).filter_map(|e| Some((e.at(0)?.str()?, e.at(1)?)))
}

pub fn entry<'a>(summary: &'a [u8], name: &str) -> Option<Entry<'a>> {
    let v = refs(summary).find(|(n, _)| *n == name)?.1;
    let more = v.at(2)?;
    let data = more.get("xa.data", "(tts)")?;
    let date = more.get("ot.ts", "t")?.u64()?.swap_bytes();
    Some(Entry { commit: hash(v.at(1)).ok()?, date, size: data.at(1)?.u64()?.swap_bytes(), metadata: data.at(2)?.str()? })
}

/// `find`: the applications whose name has `text` in it.
pub fn find(host: &mut dyn Host, keys: &[Key], text: &str) -> Done<()> {
    let s = summary(host, keys)?;
    let text = text.to_ascii_lowercase();
    let mut none = true;
    for id in applications(&s).filter(|id| id.to_ascii_lowercase().contains(&text)) {
        host.say(id);
        none = false;
    }
    if none { Err(text!("no application has '{}' in its name", text)) } else { Ok(()) }
}

/// `install`: an application and its runtime, or their newer versions.
/// `shown`: what the user was told it asks for (`wants::mark`); it must be
/// what it asks for still.
pub fn install(host: &mut dyn Host, keys: &[Key], id: &str, shown: Option<&str>) -> Done<()> {
    let s = summary(host, keys)?;
    if let (Some(shown), Some(e)) = (shown, entry(&s, &format!("app/{id}/x86_64/stable"))) {
        if wants::mark(e.metadata) != shown {
            return Err(text!("{} has a new version, which may ask for something else: look at it again", id));
        }
    }
    put(host, &s, id).and(prune(host))
}

/// `update`: every installed application, its runtime and translations. One
/// that would get more than it had waits for the user to install it again.
pub fn update(host: &mut dyn Host, keys: &[Key]) -> Done<()> {
    let s = summary(host, keys)?;
    let mut failed = 0;
    for id in folders(host, &format!("{FLAT}/app")) {
        let Some((_, now)) = version(host, &format!("{FLAT}/app/{id}")) else { continue };
        let more = entry(&s, &format!("app/{id}/x86_64/stable")).map_or(Vec::new(), |e| wants::more(&now, e.metadata));
        let done = if more.is_empty() {
            put(host, &s, &id)
        } else {
            Err(text!("its new version also wants to {}: install it again to agree", more.join(", ")))
        };
        if let Err(e) = done {
            host.say(&format!("{id}: {e}"));
            failed += 1;
        }
    }
    prune(host)?;
    match failed {
        0 => Ok(()),
        1 => Err(t!("one application was not updated").into()),
        n => Err(text!("{} applications were not updated", n)),
    }
}

/// Puts in place what the summary has of `id` and all it needs.
pub(crate) fn put(host: &mut dyn Host, s: &[u8], id: &str) -> Done<()> {
    let name = format!("app/{id}/x86_64/stable");
    let app = entry(s, &name).ok_or_else(|| text!("no application is named {}: try 'run flat find TEXT'", id))?;
    let runtime = runtime_of(app.metadata).ok_or(DAMAGED)?;
    let its = entry(s, &runtime).ok_or_else(|| text!("{} needs {}, which is not there", id, runtime))?;
    let both = [(&runtime, its), (&name, app)];
    for (name, e) in &both {
        bring(host, name, &folder(name).ok_or(DAMAGED)?, e, None)?;
    }
    menu::write(host, id);
    // arcane speaks English: only another language has something to add.
    let language = menu::language(host).0;
    for (name, _) in both.iter().flat_map(|(name, e)| locales(name, e.metadata)).filter(|_| language != "en") {
        if let (Some(at), Some(e)) = (folder(&name), entry(s, &name)) {
            // The application is there without it: the next update tries again.
            if let Err(why) = bring(host, &name, &at, &e, Some(language)) {
                host.say(&format!("{name}: {why}"));
            }
        }
    }
    Ok(())
}

/// Puts `name` in `folder`, unless it is there; the version before goes
/// once the new one is whole. `language`: only that one's folder of a set
/// of translations.
fn bring(host: &mut dyn Host, name: &str, folder: &str, e: &Entry, language: Option<&str>) -> Done<()> {
    let commit = hex(&e.commit);
    let active = format!("{folder}/active");
    if let Some((now, date)) = in_use(host, folder) {
        let whole = |l| host.list(&format!("{folder}/{}/files/{l}", &commit[..12])).is_some();
        if now == commit && language.is_none_or(whole) {
            host.say(&text!("{}: up to date", name));
            return clear_old(host, folder, &commit);
        }
        // An old summary has a good signature too.
        if date > e.date {
            return Err(text!("the repository only has a version of {} older than yours: nothing was changed", name));
        }
    }
    // Its size is that of all the languages.
    let size = if language.is_some() { 0 } else { e.size };
    host.say(&match language {
        Some(l) => text!("{}: only '{}'", name, l),
        None => text!("{}: {} MB to download", name, size.div_ceil(1_000_000)),
    });
    let new = format!("{folder}/{}", &commit[..12]);
    // The same translations, for another language.
    if !host.unused(&new) {
        return Err(t!("an application that runs uses it: close it, then update").into());
    }
    // What a try that was cut left.
    clear(host, &new)?;
    let mut b = Bring { language, ..Bring::new(host, &new, size) };
    let done = b.all(&e.commit).and_then(|()| {
        // What the user was shown comes from the summary, what it gets from
        // this file.
        if host.read(&format!("{new}/metadata")).as_deref() != Some(e.metadata.as_bytes()) {
            return Err(text!("{} asks for something else than the repository says: it was not installed", name));
        }
        if host.write(&active, format!("{commit} {}", e.date).as_bytes()) { Ok(()) } else { Err(t!("the disk is full").into()) }
    });
    if let Err(e) = done {
        let _ = clear(host, &new);
        return Err(e);
    }
    host.say(&text!("{}: installed", name));
    clear_old(host, folder, &commit)
}

/// The commit in use in `folder`, and its date.
pub fn in_use(host: &mut dyn Host, folder: &str) -> Option<(String, u64)> {
    let active = String::from_utf8(host.read(&format!("{folder}/active"))?).ok()?;
    let (commit, date) = active.split_once(' ')?;
    (commit.len() == 64 && commit.is_ascii()).then_some((commit.into(), date.parse().ok()?))
}

/// Deletes the versions in `folder` other than `commit`.
fn clear_old(host: &mut dyn Host, folder: &str, commit: &str) -> Done<()> {
    for old in folders(host, folder) {
        let old = format!("{folder}/{old}");
        // One that runs keeps its files: they go another time.
        if !old.ends_with(&commit[..12]) && host.unused(&old) {
            clear(host, &old)?;
        }
    }
    Ok(())
}

/// Deletes an application's or a runtime's folder. What says that it is
/// installed goes first: cut half way, it must not pass for whole.
fn forget(host: &mut dyn Host, folder: &str) -> Done<()> {
    clear(host, &format!("{folder}/active"))?;
    clear(host, folder)
}

/// Deletes a file or a folder and all in it, if it is there.
fn clear(host: &mut dyn Host, path: &str) -> Done<()> {
    for name in host.list(path).unwrap_or_default() {
        clear(host, &format!("{path}/{}", name.trim_end_matches('/')))?;
    }
    match host.delete(path) {
        Ok(()) | Err(-2) => Ok(()),
        Err(code) => Err(text!("{}: {}", path, error_text(code))),
    }
}

/// The names in a folder of folders.
pub fn folders(host: &mut dyn Host, path: &str) -> Vec<String> {
    let all = host.list(path).unwrap_or_default();
    all.iter().filter_map(|n| n.strip_suffix('/')).map(String::from).collect()
}

/// The runtime of an installed application; None if it is not installed.
pub fn installed(host: &mut dyn Host, id: &str) -> Option<String> {
    runtime_of(&version(host, &format!("{FLAT}/app/{id}"))?.1)
}

/// The folders of what an installed application needs.
fn needs(host: &mut dyn Host, id: &str) -> Vec<String> {
    let Some((_, its)) = version(host, &format!("{FLAT}/app/{id}")) else { return Vec::new() };
    let mut names: Vec<_> = locales(&format!("app/{id}/x86_64/stable"), &its).into_iter().map(|l| l.0).collect();
    if let Some(runtime) = runtime_of(&its) {
        if let Some((_, base)) = folder(&runtime).and_then(|f| version(host, &f)) {
            names.extend(locales(&runtime, &base).into_iter().map(|l| l.0));
        }
        names.push(runtime);
    }
    names.iter().filter_map(|n| folder(n)).collect()
}

pub fn list(host: &mut dyn Host) {
    let apps = folders(host, &format!("{FLAT}/app"));
    let mut none = true;
    for id in apps {
        if let Some(runtime) = installed(host, &id) {
            host.say(&format!("{id}  ({runtime})"));
            none = false;
        }
    }
    if none {
        host.say(t!("nothing is installed"));
    }
}

/// `remove`: an application, and the runtimes no other one needs.
pub fn remove(host: &mut dyn Host, id: &str) -> Done<()> {
    let at = format!("{FLAT}/app/{id}");
    if !valid(id) || host.list(&at).is_none() {
        return Err(text!("{} is not installed", id));
    }
    if !host.unused(&at) {
        return Err(text!("{} is running: close it first", id));
    }
    menu::forget(host, id, &[]);
    forget(host, &at)?;
    host.say(&text!("{}: removed", id));
    prune(host)
}

/// Deletes the runtimes and translations no application needs. What one that
/// runs still uses goes another time.
fn prune(host: &mut dyn Host) -> Done<()> {
    let apps = folders(host, &format!("{FLAT}/app"));
    let used: Vec<_> = apps.iter().flat_map(|id| needs(host, id)).collect();
    let runtimes = format!("{FLAT}/runtime");
    for name in folders(host, &runtimes) {
        for branch in folders(host, &format!("{runtimes}/{name}")) {
            let at = format!("{runtimes}/{name}/{branch}");
            if !used.contains(&at) && host.unused(&at) {
                forget(host, &at)?;
                host.say(&text!("{} {}: removed, nothing needs it", name, branch));
            }
        }
        // Refused while a branch is in it.
        let _ = host.delete(&format!("{runtimes}/{name}"));
    }
    Ok(())
}

/// One download: a commit's files into `folder`.
pub struct Bring<'a> {
    host: &'a mut dyn Host,
    folder: &'a str,
    trees: BTreeMap<Hash, Vec<u8>>,
    /// The files not there yet, and where they go; None before the folders
    /// are made.
    files: Option<BTreeMap<Hash, Vec<String>>>,
    /// Only this folder of `files`, and `metadata`.
    language: Option<&'a str>,
    got: u64,
    size: u64,
    said: u64,
}

/// A file as it comes by itself, checked.
pub struct Loose {
    link: bool,
    /// What is in it, or what a link names.
    pub content: Vec<u8>,
}

/// A file as the repository keeps it by itself: a header, then the content,
/// deflated.
struct Packed<'a> {
    size: u64,
    /// What a link names; empty for a file.
    to: &'a str,
    /// Its owner, group and mode.
    ids: &'a [u8],
    xattrs: &'a [u8],
    rest: &'a [u8],
}

impl<'a> Packed<'a> {
    fn read(b: &'a [u8]) -> Done<Packed<'a>> {
        let n = b.first_chunk().map_or(0, |n| u32::from_be_bytes(*n) as usize);
        let (Some(head), Some(rest)) = (b.get(8..8 + n), b.get(8 + n..)) else { return Err(DAMAGED.into()) };
        let v = Value::new("(tuuuusa(ayay))", head);
        let (Some(size), Some(to), Some(xattrs)) = (v.at(0).and_then(|n| n.u64()), v.at(5).and_then(|s| s.str()), v.at(6))
        else {
            return Err(DAMAGED.into());
        };
        Ok(Packed { size: size.swap_bytes(), to, ids: &head[8..20], xattrs: xattrs.bytes, rest })
    }

    fn unpack(&self, hash: &Hash) -> Done<Loose> {
        if self.size > MAX as u64 {
            return Err(text!("it has a file of {} MB: too large for flat", self.size / 1_000_000));
        }
        let content = if self.to.is_empty() { inflated(self.rest, self.size as usize).ok_or(DAMAGED)? } else { self.to.as_bytes().to_vec() };
        Ok(Loose { link: checked(hash, self.ids, self.xattrs, &content)?, content })
    }
}

const COMMIT: &str = "(a{sv}aya(say)sstayay)";
const TREE: &str = "(a(say)a(sayay))";

impl<'a> Bring<'a> {
    pub fn new(host: &'a mut dyn Host, folder: &'a str, size: u64) -> Bring<'a> {
        Bring { host, folder, trees: BTreeMap::new(), files: None, language: None, got: 0, size, said: 0 }
    }

    /// The folder a commit is of.
    pub fn root(&mut self, commit: &Hash) -> Done<Hash> {
        hash(Value::new(COMMIT, &self.object(commit, "commit")?).at(6))
    }

    /// What is in the folder `tree`: its files (`what` 0) or folders (1).
    pub fn names(&mut self, tree: &Hash, what: usize) -> Done<BTreeMap<String, Hash>> {
        let tree = self.object(tree, "dirtree")?;
        let all = Value::new(TREE, &tree).at(what).ok_or(DAMAGED)?;
        all.iter().map(|e| Ok((e.at(0).and_then(|n| n.str()).ok_or(DAMAGED)?.into(), hash(e.at(1))?))).collect()
    }

    pub fn child(&mut self, tree: &Hash, what: usize, name: &str) -> Done<Option<Hash>> {
        Ok(self.names(tree, what)?.remove(name))
    }

    fn all(&mut self, commit: &Hash) -> Done<()> {
        let delta = delta(commit);
        // A repository may have no delta: each file is then one download.
        let head = if self.language.is_some() { None } else { self.get(&format!("{delta}/superblock"))? }.unwrap_or_default();
        let head = Value::new("(a{sv}tayay(a{sv}aya(say)sstayay)aya(uayttay)a(yaytt))", &head);
        let mut body = head.at(4).map_or(Vec::new(), |c| c.bytes.to_vec());
        if digest(&body) != *commit {
            body = self.object(commit, "commit")?;
        }
        let root = hash(Value::new(COMMIT, &body).at(6))?;
        for (i, part) in head.at(6).into_iter().flat_map(|p| p.iter()).enumerate() {
            let packed = self.get(&format!("{delta}/{i}"))?.ok_or(DAMAGED)?;
            let room = part.at(3).and_then(|n| n.u64()).unwrap_or(0) as usize;
            let part = part.at(4).ok_or(DAMAGED)?.bytes;
            let data = match packed.split_first().ok_or(DAMAGED)? {
                (0, b) => b.to_vec(),
                (b'x', b) => xz::unxz(b, room, MAX).ok_or(DAMAGED)?,
                _ => return Err(DAMAGED.into()),
            };
            drop(packed);
            self.part(&data, part, &root)?;
        }
        self.make_folders(&root)?;
        // What the delta left out: the large files.
        while let Some((hash, _)) = self.files.as_ref().and_then(|f| f.first_key_value()) {
            let hash = *hash;
            self.packed(&hash)?;
        }
        Ok(())
    }

    fn get(&mut self, path: &str) -> Done<Option<Vec<u8>>> {
        self.host.at(self.got, self.size);
        let b = self.host.get(path, MAX)?;
        self.got += b.as_ref().map_or(0, |b| b.len() as u64);
        let part = (self.got * 20).checked_div(self.size).unwrap_or(0).min(20);
        if part > self.said {
            self.said = part;
            self.host.say(&format!("  {} %", part * 5));
        }
        Ok(b)
    }

    /// An object that is stored as it is, its hash checked.
    fn object(&mut self, hash: &Hash, kind: &str) -> Done<Vec<u8>> {
        let name = hex(hash);
        let b = self.get(&format!("objects/{}/{}.{kind}", &name[..2], &name[2..]))?;
        b.filter(|b| digest(b) == *hash).ok_or(DAMAGED.into())
    }

    /// Makes the commit's folders, and notes where its files go.
    fn make_folders(&mut self, root: &Hash) -> Done<()> {
        if self.files.is_some() {
            return Ok(());
        }
        for (i, _) in self.folder.match_indices('/').skip(2).chain([(self.folder.len(), "")]) {
            self.folder_at(&self.folder[..i])?;
        }
        let mut files = BTreeMap::<_, Vec<_>>::new();
        let mut todo = alloc::vec![(*root, String::from(self.folder))];
        let mut things = 0;
        while let Some((hash_, at)) = todo.pop() {
            let tree = match self.trees.get(&hash_) {
                Some(t) => t.clone(),
                None => self.object(&hash_, "dirtree")?,
            };
            let tree = Value::new(TREE, &tree);
            let mut names = BTreeSet::new();
            let mut path = |v: Value| {
                let name = v.at(0).and_then(|n| n.str()).filter(|n| one_name(n) && names.insert(String::from(*n))).ok_or(DAMAGED)?;
                Ok::<_, String>(format!("{at}/{name}"))
            };
            let (inside, below) = (tree.at(0).ok_or(DAMAGED)?, tree.at(1).ok_or(DAMAGED)?);
            things += inside.len() + below.len();
            if things > MAX_THINGS {
                return Err(t!("it has too many files").into());
            }
            let start = self.folder.len() + 1;
            let language = self.language;
            let wanted = |path: &str| {
                let mut parts = path[start..].split('/');
                language.is_none_or(|l| matches!(parts.next(), Some("files" | "metadata")) && parts.next().is_none_or(|p| p == l))
            };
            for f in inside.iter() {
                let path = path(f)?;
                if wanted(&path) {
                    files.entry(hash(f.at(1))?).or_default().push(path);
                }
            }
            for f in below.iter() {
                let path = path(f)?;
                if !wanted(&path) {
                    continue;
                }
                self.folder_at(&path)?;
                todo.push((hash(f.at(1))?, path));
            }
        }
        // There, though the repository may have nothing in it: it was
        // looked for.
        if let Some(l) = self.language {
            self.folder_at(&format!("{}/files", self.folder))?;
            self.folder_at(&format!("{}/files/{l}", self.folder))?;
        }
        self.trees.clear();
        self.files = Some(files);
        Ok(())
    }

    fn folder_at(&mut self, path: &str) -> Done<()> {
        match self.host.make_folder(path) {
            Ok(()) | Err(-3) => Ok(()),
            Err(code) => Err(text!("{}: {}", path, error_text(code))),
        }
    }

    /// Takes the objects out of a delta's part. What it says is not
    /// trusted: each object is checked by its hash.
    fn part(&mut self, data: &[u8], objects: &[u8], root: &Hash) -> Done<()> {
        let v = Value::new("(a(uuu)aa(ayay)ayay)", data);
        let (Some(modes), Some(xattrs), Some(data), Some(ops)) = (v.at(0), v.at(1), v.at(2), v.at(3)) else {
            return Err(DAMAGED.into());
        };
        let (data, mut ops) = (data.bytes, ops.bytes);
        for object in objects.chunks_exact(33) {
            let hash: Hash = object[1..].try_into().unwrap();
            // The one operation a delta from nothing has; what another
            // one makes is downloaded by itself.
            match ops.split_first() {
                Some((b'S', rest)) => ops = rest,
                _ => return Ok(()),
            }
            let mut number = || {
                let n = ops.iter().position(|b| b & 0x80 == 0).filter(|n| *n < 9).ok_or(DAMAGED)? + 1;
                let v = ops[..n].iter().rev().fold(0, |v, b| v << 7 | (b & 0x7F) as usize);
                ops = &ops[n..];
                Ok::<_, String>(v)
            };
            // A file's owner and mode come first, then its attributes.
            let like = if object[0] == 1 { Some((modes.at(number()?), xattrs.at(number()?))) } else { None };
            let (size, at) = (number()?, number()?);
            let bytes = at.checked_add(size).and_then(|end| data.get(at..end)).ok_or(DAMAGED)?;
            match like {
                Some((mode, xattrs)) => {
                    self.make_folders(root)?;
                    let (mode, xattrs) = (mode.ok_or(DAMAGED)?, xattrs.ok_or(DAMAGED)?);
                    self.file(&hash, mode.bytes, xattrs.bytes, bytes)?;
                }
                None if object[0] == 2 && digest(bytes) == hash => {
                    self.trees.insert(hash, bytes.to_vec());
                }
                None => {}
            }
        }
        Ok(())
    }

    fn packed(&mut self, hash: &Hash) -> Done<()> {
        let b = self.filez(hash)?;
        let f = match Packed::read(&b)? {
            p if p.to.is_empty() && p.size > CHUNK as u64 => return self.large(hash, &p),
            p => p.unpack(hash)?,
        };
        self.place(hash, f.link, &f.content)
    }

    /// Downloads a file by itself: a header with its size, then its
    /// content, deflated.
    pub fn loose(&mut self, hash: &Hash) -> Done<Loose> {
        Packed::read(&self.filez(hash)?)?.unpack(hash)
    }

    fn filez(&mut self, hash: &Hash) -> Done<Vec<u8>> {
        let name = hex(hash);
        self.get(&format!("objects/{}/{}.filez", &name[..2], &name[2..]))?.ok_or(DAMAGED.into())
    }

    /// Unpacks a file to the disk a piece at a time: two copies of it do not
    /// fit in the memory a program has.
    fn large(&mut self, hash: &Hash, p: &Packed) -> Done<()> {
        if p.size > MAX_FILE {
            return Err(text!("it has a file of {} MB: too large for flat", p.size / 1_000_000));
        }
        let paths = self.files.as_mut().and_then(|f| f.remove(hash)).unwrap_or_default();
        let (link, mut sha) = head_of(p.ids, p.xattrs, &[])?;
        let (mut left, mut failed) = (p.size, None);
        let whole = inflate::deflate_to(p.rest.iter().copied(), &mut alloc::vec![0; CHUNK], &mut |piece| {
            // No more than it said, whatever it unpacks to.
            let Some(l) = left.checked_sub(piece.len() as u64) else { return false };
            left = l;
            sha.update(piece);
            failed = paths.iter().find_map(|path| self.host.append(path, piece).err().map(|code| text!("{}: {}", path, error_text(code))));
            failed.is_none()
        });
        match failed {
            Some(why) => Err(why),
            None if whole.is_ok() && left == 0 && !link && sha.finish() == *hash => Ok(()),
            None => Err(DAMAGED.into()),
        }
    }

    /// Checks a file, and writes it everywhere it goes.
    fn file(&mut self, hash: &Hash, ids: &[u8], xattrs: &[u8], content: &[u8]) -> Done<()> {
        if !self.files.as_ref().is_some_and(|f| f.contains_key(hash)) {
            return Ok(());
        }
        let link = checked(hash, ids, xattrs, content)?;
        self.place(hash, link, content)
    }

    /// Writes a checked file, or makes a link to `content`.
    fn place(&mut self, hash: &Hash, link: bool, content: &[u8]) -> Done<()> {
        for path in self.files.as_mut().and_then(|f| f.remove(hash)).unwrap_or_default() {
            let done = if link {
                let to = core::str::from_utf8(content).map_err(|_| DAMAGED)?;
                self.host.make_link(&path, to)
            } else {
                let (first, rest) = content.split_at(content.len().min(CHUNK));
                self.host.append(&path, first).and_then(|()| rest.chunks(CHUNK).try_for_each(|c| self.host.append(&path, c)))
            };
            done.map_err(|code| text!("{}: {}", path, error_text(code)))?;
        }
        Ok(())
    }
}

/// Is this the file `hash` names? `ids`: its owner, group and mode;
/// `content`: what is in it, or what a link names (true: it is one).
fn checked(hash: &Hash, ids: &[u8], xattrs: &[u8], content: &[u8]) -> Done<bool> {
    let (link, mut sha) = head_of(ids, xattrs, content)?;
    if !link {
        sha.update(content);
    }
    if sha.finish() == *hash { Ok(link) } else { Err(DAMAGED.into()) }
}

/// Whether it is a link, and its hash up to a file's content. `to`: what a
/// link names.
fn head_of(ids: &[u8], xattrs: &[u8], to: &[u8]) -> Done<(bool, Sha256)> {
    let link = match u32::from_be_bytes(ids[8..12].try_into().unwrap()) & 0o170000 {
        0o100000 => false,
        0o120000 => true,
        _ => return Err(DAMAGED.into()),
    };
    let to = if link { to } else { &[] };
    // Its hash is that of a header, (uuuusa(ayay)) after its size, and the
    // content.
    let mut head = Vec::from(ids);
    head.extend_from_slice(&[0; 4]);
    head.extend_from_slice(to);
    head.push(0);
    let end = head.len();
    head.extend_from_slice(xattrs);
    let z = match end + xattrs.len() {
        0..=0xFE => 1,
        0xFF..=0xFFFD => 2,
        _ => 4,
    };
    head.extend_from_slice(&end.to_le_bytes()[..z]);
    let mut sha = Sha256::new();
    sha.update(&(head.len() as u32).to_be_bytes());
    sha.update(&[0; 4]);
    sha.update(&head);
    Ok((link, sha))
}

/// True for a name that names something in its own folder.
fn one_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains('/')
}
