//! mkjfs [options] <out.img> <folder> — makes a jfs disk image holding
//! `<folder>`'s tree, so `<folder>/arcane/home/a.txt` becomes `/arcane/home/a.txt`.
//!
//! Options:
//!   --sectors N   the disk's size in sectors (default: 16 MiB, or more if
//!                 the files need it: their size, the table and free room)
//!   --free MIB    free room when the size is not given (default: a quarter
//!                 of the files' size, at least 1 MiB)
//!   --table N     the table's size in sectors (default: room for the
//!                 files' lines and half as many again, at least
//!                 `jfs::default_table`)
//!
//!   --links       store symbolic links as jfs links (what Linux programs
//!                 such as Wine need), not what they name
//!
//! Symbolic links are followed: a link to a file stores its content (once:
//! files of the same content share their sectors), a link to a folder
//! stores the folder. Links that lead nowhere, or to a folder they are in,
//! are left out with a warning. With `--links` they are kept as links.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::exit;

use jfs::mem::MemDisk;
use jfs::{default_table, max_entries, Error, Table, Volume, DEFAULT_SECTORS, MAX_ENTRIES, MAX_TABLE_SECTORS, SECTOR};

/// A folder or a file to store.
struct Item {
    path: String,
    /// None for a folder (or a link).
    file: Option<Source>,
    /// What a link names (`--links`).
    link: Option<Vec<u8>>,
}

struct Source {
    from: PathBuf,
    size: u64,
    hash: u64,
}

#[derive(Default)]
struct Options {
    sectors: Option<u32>,
    free_mib: Option<u64>,
    table: Option<u32>,
    links: bool,
}

/// Goes through `from` (stored as `to`) in name order, each folder before
/// what it holds; `seen` holds the real folders above, against loops.
fn collect(from: &Path, to: &str, links: bool, seen: &mut Vec<PathBuf>, out: &mut Vec<Item>) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .map_err(|e| format!("{}: {e}", from.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", from.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().into_string().map_err(|n| format!("{}: bad name {n:?}", from.display()))?;
        let path = if to == "/" { format!("/{name}") } else { format!("{to}/{name}") };
        let source = e.path();
        if links && e.file_type().map_err(|err| format!("{}: {err}", source.display()))?.is_symlink() {
            use std::os::unix::ffi::OsStrExt;
            let target = std::fs::read_link(&source).map_err(|err| format!("{}: {err}", source.display()))?;
            out.push(Item { path, file: None, link: Some(target.as_os_str().as_bytes().to_vec()) });
            continue;
        }
        let meta = match std::fs::metadata(&source) {
            Ok(m) => m,
            Err(err) => {
                eprintln!("mkjfs: left out {}: {err}", source.display());
                continue;
            }
        };
        if meta.is_dir() {
            let real = std::fs::canonicalize(&source).map_err(|err| format!("{}: {err}", source.display()))?;
            if seen.contains(&real) {
                eprintln!("mkjfs: left out {}: a link to a folder it is in", source.display());
                continue;
            }
            out.push(Item { path: path.clone(), file: None, link: None });
            seen.push(real);
            collect(&source, &path, links, seen, out)?;
            seen.pop();
        } else {
            let data = std::fs::read(&source).map_err(|err| format!("{}: {err}", source.display()))?;
            let mut h = std::collections::hash_map::DefaultHasher::new();
            data.hash(&mut h);
            out.push(Item { path, file: Some(Source { from: source, size: data.len() as u64, hash: h.finish() }), link: None });
        }
    }
    Ok(())
}

/// The longest a table line can be: `file <start> <size> <path>\n`.
fn line_len(item: &Item, start_digits: usize) -> usize {
    match (&item.file, &item.link) {
        (Some(s), _) => 5 + start_digits + 1 + s.size.to_string().len() + 1 + item.path.len() + 1,
        (None, Some(l)) => 5 + start_digits + 1 + l.len().to_string().len() + 1 + item.path.len() + 1,
        (None, None) => 7 + item.path.len() + 1,
    }
}

/// Table sectors the lines need, packed as jfs packs them (first fit).
fn table_need(items: &[Item]) -> u32 {
    let mut used: Vec<usize> = vec![13]; // folder /arcane
    for item in items.iter().filter(|i| i.path != jfs::ROOT) {
        let n = line_len(item, 10);
        match used.iter_mut().find(|u| **u + n <= SECTOR) {
            Some(u) => *u += n,
            None => used.push(n),
        }
    }
    let mut need = used.len() as u32;
    while max_entries(need) <= items.len() && need < MAX_TABLE_SECTORS {
        need += 1;
    }
    need
}

/// The disk's size and its table's, in sectors.
fn sizes(items: &[Item], o: &Options) -> Result<(u32, u32), String> {
    let mut seen = std::collections::HashSet::new();
    let mut data = 0u64;
    for s in items.iter().filter_map(|i| i.file.as_ref()) {
        if seen.insert((s.size, s.hash)) {
            data += s.size.div_ceil(SECTOR as u64);
        }
    }
    data += items.iter().filter(|i| i.link.is_some()).count() as u64;
    let need = table_need(items);
    let mut table = o.table.unwrap_or((need + need / 2 + 8).max(jfs::V1_TABLE_SECTORS));
    let free = match o.free_mib {
        Some(m) => m * (1 << 20) / SECTOR as u64,
        None => (data / 4).max(2048),
    };
    let sectors = match o.sectors {
        Some(n) => n as u64,
        None => {
            let mut n = (1 + table as u64 + data + free).max(DEFAULT_SECTORS as u64);
            if o.table.is_none() {
                table = table.max(default_table(n.min(u32::MAX as u64) as u32)).min(MAX_TABLE_SECTORS);
                n = n.max(1 + table as u64 + data + free);
            }
            // A disk with blocks of 4 KiB has none for a part of one.
            n.next_multiple_of((1 << 20) / SECTOR as u64)
        }
    };
    if table < need || table > MAX_TABLE_SECTORS {
        return Err(format!("the table needs {need} sectors, at most {MAX_TABLE_SECTORS}"));
    }
    if sectors > u32::MAX as u64 || sectors < 1 + table as u64 + data {
        return Err(format!("the files need {} sectors", 1 + table as u64 + data));
    }
    Ok((sectors as u32, table))
}

fn build(out: &str, folder: &str, o: &Options) -> Result<String, String> {
    let mut items = Vec::new();
    let top = std::fs::canonicalize(folder).map_err(|e| format!("{folder}: {e}"))?;
    collect(Path::new(folder), "/", o.links, &mut vec![top], &mut items)?;
    if items.len() >= MAX_ENTRIES {
        return Err(format!("{} files and folders, jfs holds at most {}", items.len() + 1, MAX_ENTRIES));
    }
    let (sectors, table_sectors) = sizes(&items, o)?;
    let mut v = Volume::format_with(MemDisk::new(sectors), Table::leaked(table_sectors), table_sectors).map_err(|e| format!("{e:?}"))?;
    // Content seen: (size, hash) -> where it is, and where it came from.
    let mut stored: HashMap<(u64, u64), (String, PathBuf)> = HashMap::new();
    let mut shared = 0;
    for item in &items {
        let fail = |err: Error| format!("{}: {err:?}", item.path);
        if let Some(target) = &item.link {
            v.make_link(&item.path, target).map_err(fail)?;
            continue;
        }
        let Some(s) = &item.file else {
            match v.make_folder(&item.path) {
                Ok(()) | Err(Error::Exists) => {}
                Err(err) => return Err(fail(err)),
            }
            continue;
        };
        let data = std::fs::read(&s.from).map_err(|err| format!("{}: {err}", s.from.display()))?;
        if let Some((first, from)) = stored.get(&(s.size, s.hash)).filter(|_| s.size > 0) {
            let same = std::fs::read(from).map_err(|err| format!("{}: {err}", from.display()))?;
            if same == data {
                v.share(&item.path, first).map_err(fail)?;
                shared += 1;
                continue;
            }
        }
        v.write(&item.path, &data).map_err(fail)?;
        stored.entry((s.size, s.hash)).or_insert((item.path.clone(), s.from.clone()));
    }
    let u = v.usage();
    let bytes = std::mem::take(&mut v.disk().bytes);
    std::fs::write(out, bytes).map_err(|e| format!("{out}: {e}"))?;
    Ok(format!(
        "{out}: {} files ({shared} sharing another's sectors), {} folders, {} of {} MiB used, table of {table_sectors} sectors",
        u.files,
        u.folders,
        (u.used as u64 * SECTOR as u64).div_ceil(1 << 20),
        (sectors as u64 * SECTOR as u64) >> 20
    ))
}

fn usage() -> ! {
    eprintln!("usage: mkjfs [--sectors N] [--free MIB] [--table N] [--links] <out.img> <folder>");
    exit(2);
}

fn main() {
    let mut o = Options::default();
    let mut rest = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut number = || args.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or_else(|| usage());
        match a.as_str() {
            "--sectors" => o.sectors = Some(u32::try_from(number()).unwrap_or_else(|_| usage())),
            "--free" => o.free_mib = Some(number()),
            "--table" => o.table = Some(u32::try_from(number()).unwrap_or_else(|_| usage())),
            "--links" => o.links = true,
            _ if a.starts_with("--") => usage(),
            _ => rest.push(a),
        }
    }
    if rest.len() != 2 {
        usage();
    }
    match build(&rest[0], &rest[1], &o) {
        Ok(summary) => println!("mkjfs: {summary}"),
        Err(e) => {
            eprintln!("mkjfs: {e}");
            exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("mkjfs-test-{}-{name}", std::process::id()))
    }

    fn mount(img: &Path) -> Volume<'static, MemDisk> {
        let mut disk = MemDisk { bytes: std::fs::read(img).unwrap() };
        let table = Table::leaked(jfs::table_sectors(&mut disk).unwrap());
        Volume::mount(disk, table).unwrap()
    }

    fn read(v: &mut Volume<MemDisk>, path: &str) -> Vec<u8> {
        let mut buf = vec![0; v.info(path).unwrap().size as usize];
        v.read(path, 0, &mut buf).unwrap();
        buf
    }

    #[test]
    fn mkjfs_copies_tree() {
        let dir = temp("tree");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("arcane/home")).unwrap();
        std::fs::write(dir.join("arcane/home/a.txt"), "hello").unwrap();
        let img = temp("tree.img");
        build(img.to_str().unwrap(), dir.to_str().unwrap(), &Options::default()).unwrap();
        let mut v = mount(&img);
        assert_eq!(read(&mut v, "/arcane/home/a.txt"), b"hello");
        assert_eq!(v.usage().sectors, DEFAULT_SECTORS);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&img).ok();
    }

    /// Links: a library's other names share its sectors; a link to a
    /// folder is a copy; a broken link and a loop are left out.
    #[cfg(unix)]
    #[test]
    fn mkjfs_follows_links_and_stores_content_once() {
        use std::os::unix::fs::symlink;
        let dir = temp("links");
        let _ = std::fs::remove_dir_all(&dir);
        let lib = dir.join("arcane/linux/usr/lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("libfoo.so.1.2.3"), vec![5u8; 100_000]).unwrap();
        symlink("libfoo.so.1.2.3", lib.join("libfoo.so.1")).unwrap();
        symlink("libfoo.so.1", lib.join("libfoo.so")).unwrap();
        symlink("nowhere", lib.join("broken")).unwrap();
        symlink("lib", dir.join("arcane/linux/usr/lib64")).unwrap();
        symlink("..", lib.join("up")).unwrap();
        let img = temp("links.img");
        build(img.to_str().unwrap(), dir.to_str().unwrap(), &Options { free_mib: Some(1), ..Options::default() })
            .unwrap();
        let mut v = mount(&img);
        assert_eq!(read(&mut v, "/arcane/linux/usr/lib/libfoo.so"), vec![5u8; 100_000]);
        assert_eq!(read(&mut v, "/arcane/linux/usr/lib64/libfoo.so.1"), vec![5u8; 100_000]);
        assert!(v.info("/arcane/linux/usr/lib/broken").is_err());
        assert!(v.info("/arcane/linux/usr/lib/up").is_err());
        let data = 100_000u32.div_ceil(512);
        assert_eq!(v.usage().used, v.data_start() + data, "6 names, one content");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&img).ok();
    }

    /// `--links`: links stay links, whatever they name (even nothing).
    #[cfg(unix)]
    #[test]
    fn mkjfs_keeps_links() {
        use std::os::unix::fs::symlink;
        let dir = temp("keep");
        let _ = std::fs::remove_dir_all(&dir);
        let dd = dir.join("arcane/linux/root/.wine/dosdevices");
        std::fs::create_dir_all(dir.join("arcane/linux/root/.wine/drive_c")).unwrap();
        std::fs::create_dir_all(&dd).unwrap();
        symlink("../drive_c", dd.join("c:")).unwrap();
        symlink("/", dd.join("z:")).unwrap();
        symlink("nowhere", dd.join("broken")).unwrap();
        let img = temp("keep.img");
        build(img.to_str().unwrap(), dir.to_str().unwrap(), &Options { links: true, ..Options::default() }).unwrap();
        let mut v = mount(&img);
        let d = "/arcane/linux/root/.wine/dosdevices";
        assert_eq!(v.info(&format!("{d}/c:")).unwrap().kind, jfs::Kind::Link);
        assert_eq!(read(&mut v, &format!("{d}/c:")), b"../drive_c");
        assert_eq!(read(&mut v, &format!("{d}/z:")), b"/");
        assert_eq!(read(&mut v, &format!("{d}/broken")), b"nowhere");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&img).ok();
    }

    #[test]
    fn mkjfs_sizes_the_disk_from_the_files() {
        let dir = temp("big");
        let _ = std::fs::remove_dir_all(&dir);
        let mut expect = Vec::new();
        for f in 0..30 {
            let folder = dir.join(format!("arcane/linux/usr/share/icons/Adwaita/symbolic/legacy-{f}"));
            std::fs::create_dir_all(&folder).unwrap();
            for i in 0..200 {
                let name = format!("{i}-{}+symbolic@2x,{}.svg", "n".repeat(i % 90), f);
                std::fs::write(folder.join(&name), format!("{f} {i}")).unwrap();
                expect.push((format!("/arcane/linux/usr/share/icons/Adwaita/symbolic/legacy-{f}/{name}"), format!("{f} {i}")));
            }
        }
        std::fs::write(dir.join("arcane/big"), vec![1u8; 20 << 20]).unwrap();
        let img = temp("big.img");
        let summary = build(img.to_str().unwrap(), dir.to_str().unwrap(), &Options::default()).unwrap();
        assert!(summary.contains("6001 files"), "{summary}");
        let mut v = mount(&img);
        assert!(v.usage().sectors > DEFAULT_SECTORS);
        assert_eq!(v.usage().sectors % 2048, 0);
        for (p, content) in expect.iter().step_by(13) {
            assert_eq!(read(&mut v, p), content.as_bytes());
        }
        // Too small a disk, or too small a table, is said.
        let small = Options { sectors: Some(30_000), ..Options::default() };
        assert!(build(img.to_str().unwrap(), dir.to_str().unwrap(), &small).unwrap_err().contains("the files need"));
        let small = Options { table: Some(100), ..Options::default() };
        assert!(build(img.to_str().unwrap(), dir.to_str().unwrap(), &small).unwrap_err().contains("the table needs"));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&img).ok();
    }
}
