//! mkjfs <out.img> <folder> — makes a jfs disk image holding `<folder>`'s
//! tree, so `<folder>/jiro/home/a.txt` becomes `/jiro/home/a.txt`.

use std::path::Path;
use std::process::exit;

use jfs::mem::MemDisk;
use jfs::{Error, Table, Volume, DEFAULT_SECTORS};

fn copy(v: &mut Volume<MemDisk>, from: &Path, to: &str) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .map_err(|e| format!("{}: {e}", from.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", from.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().into_string().map_err(|n| format!("bad name: {n:?}"))?;
        let path = if to == "/" { format!("/{name}") } else { format!("{to}/{name}") };
        let fail = |err: Error| format!("{path}: {err:?}");
        if e.file_type().map_err(|err| err.to_string())?.is_dir() {
            match v.make_folder(&path) {
                Ok(()) | Err(Error::Exists) => {}
                Err(err) => return Err(fail(err)),
            }
            copy(v, &e.path(), &path)?;
        } else {
            let data = std::fs::read(e.path()).map_err(|err| format!("{}: {err}", e.path().display()))?;
            v.write(&path, &data).map_err(fail)?;
        }
    }
    Ok(())
}

fn build(out: &str, folder: &str) -> Result<(), String> {
    let mut table = Box::new(Table::new());
    let mut v = Volume::format(MemDisk::new(DEFAULT_SECTORS), &mut table).map_err(|e| format!("{e:?}"))?;
    copy(&mut v, Path::new(folder), "/")?;
    let bytes = std::mem::take(&mut v.disk().bytes);
    std::fs::write(out, bytes).map_err(|e| format!("{out}: {e}"))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: mkjfs <out.img> <folder>");
        exit(2);
    }
    if let Err(e) = build(&args[1], &args[2]) {
        eprintln!("mkjfs: {e}");
        exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mkjfs_copies_tree() {
        let dir = std::env::temp_dir().join(format!("mkjfs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("jiro/home")).unwrap();
        std::fs::write(dir.join("jiro/home/a.txt"), "hello").unwrap();
        let img = std::env::temp_dir().join(format!("mkjfs-test-{}.img", std::process::id()));
        build(img.to_str().unwrap(), dir.to_str().unwrap()).unwrap();
        let mut table = Box::new(Table::new());
        let disk = MemDisk { bytes: std::fs::read(&img).unwrap() };
        let mut v = Volume::mount(disk, &mut table).unwrap();
        let mut buf = [0u8; 16];
        let n = v.read("/jiro/home/a.txt", 0, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"hello");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&img).ok();
    }
}
