//! A disk in memory for the tests: folders and files by path.

use std::collections::BTreeMap;

use crate::Os;

#[derive(Default)]
pub struct Fake {
    /// None is a folder.
    things: BTreeMap<String, Option<Vec<u8>>>,
    /// Bytes that can still be written.
    pub room: usize,
    pub clip: String,
    /// The programs started, with what they were given.
    pub started: Vec<(String, String)>,
    pub now: u64,
    /// Shift, Ctrl.
    pub held: (bool, bool),
    /// What was dragged from the window, and who opens it.
    pub dragged: Vec<(String, String)>,
}

impl Fake {
    /// `path/` makes a folder, `path=text` a file.
    pub fn with(things: &[&str]) -> Fake {
        let mut f = Fake { room: usize::MAX, ..Fake::default() };
        for t in things {
            match t.split_once('=') {
                Some((p, text)) => f.things.insert(p.into(), Some(text.into())),
                None => f.things.insert(t.trim_end_matches('/').into(), None),
            };
        }
        f
    }

    pub fn has(&self, path: &str) -> bool {
        self.things.contains_key(path)
    }

    pub fn text(&self, path: &str) -> String {
        String::from_utf8(self.things[path].clone().unwrap()).unwrap()
    }

    fn inside(&self, folder: &str) -> Vec<String> {
        let start = format!("{}/", folder.trim_end_matches('/'));
        self.things.keys().filter(|p| p.starts_with(&start)).cloned().collect()
    }
}

impl Os for Fake {
    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        if folder != "/" && self.things.get(folder)?.is_some() {
            return None;
        }
        let skip = folder.trim_end_matches('/').len() + 1;
        let names = self.inside(folder).into_iter().filter(|p| !p[skip..].contains('/'));
        Some(names.map(|p| format!("{}{}", &p[skip..], if self.things[&p].is_none() { "/" } else { "" })).collect())
    }

    fn size(&mut self, path: &str) -> Option<u32> {
        self.things.get(path)?.as_ref().map(|b| b.len() as u32)
    }

    fn read_at(&mut self, path: &str, at: u32, n: usize) -> Option<Vec<u8>> {
        let b = self.things.get(path)?.as_ref()?;
        Some(b.iter().skip(at as usize).take(n).copied().collect())
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        if path.starts_with("/arcane/system") {
            return Err(-9);
        }
        let file = self.things.entry(path.into()).or_insert(Some(Vec::new())).as_mut().ok_or(-1)?;
        // As much as fits, as a disk that fills up.
        let n = data.len().min(self.room);
        self.room -= n;
        file.extend_from_slice(&data[..n]);
        if n < data.len() { Err(-6) } else { Ok(()) }
    }

    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        let folder = path.rsplit_once('/').map_or("", |(f, _)| f);
        let ok = self.things.get(folder) == Some(&None) && self.room >= data.len();
        if ok {
            self.things.insert(path.into(), Some(data.into()));
        }
        ok
    }

    fn make_folder(&mut self, path: &str) -> Result<(), i64> {
        if path.starts_with("/arcane/system") {
            return Err(-9);
        }
        if self.has(path) {
            return Err(-3);
        }
        self.things.insert(path.into(), None);
        Ok(())
    }

    fn delete(&mut self, path: &str) -> Result<(), i64> {
        if path.starts_with("/arcane/system") {
            return Err(-9);
        }
        if !self.inside(path).is_empty() {
            return Err(-7);
        }
        self.things.remove(path).map(|_| ()).ok_or(-2)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), i64> {
        if from.starts_with("/arcane/system") {
            return Err(-9);
        }
        if self.has(to) {
            return Err(-3);
        }
        let mut moved = self.inside(from);
        moved.push(from.into());
        for p in moved {
            let thing = self.things.remove(&p).ok_or(-2)?;
            self.things.insert(format!("{to}{}", &p[from.len()..]), thing);
        }
        Ok(())
    }

    fn clip_set(&mut self, text: &str) -> bool {
        self.clip = text.into();
        true
    }

    fn clip_get(&mut self) -> Option<String> {
        Some(self.clip.clone())
    }

    fn launch(&mut self, program: &str, args: &str) -> bool {
        self.started.push((program.into(), args.into()));
        true
    }

    fn drag(&mut self, path: &str, openers: &str, _: &[u32]) -> bool {
        self.dragged.push((path.into(), openers.into()));
        true
    }

    fn held(&self) -> (bool, bool) {
        self.held
    }

    fn time_ms(&mut self) -> u64 {
        self.now
    }
}
