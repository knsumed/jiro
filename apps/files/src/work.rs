//! Copying and deleting, in small steps so that the window stays alive.

use alloc::string::String;
use alloc::vec::Vec;

use crate::kinds::{free_name, join, split};
use crate::Os;

/// Bytes copied in one step.
const CHUNK: usize = 256 << 10;

#[derive(Debug)]
enum Step {
    /// Makes folder `.1` like `.0`, then all that is in it.
    CopyFolder(String, String),
    /// Copies file `.0` to `.1` from this byte on.
    Copy(String, String, u32),
    /// Deletes a file, or a folder and all that is in it.
    Clear(String),
    /// Deletes a file or an empty folder.
    Delete(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Copy,
    /// To another disk: a copy, then the first one goes.
    Move,
    Delete,
}

pub struct Job {
    pub verb: Verb,
    /// The name it is about.
    pub name: String,
    /// Bytes copied so far.
    pub bytes: u64,
    /// What to do, the next at the end.
    todo: Vec<Step>,
}

impl Job {
    /// Copies (or moves, to another disk) `from` into `folder`, under a name
    /// that is free there.
    pub fn copy(os: &mut dyn Os, from: &str, folder: &str, move_it: bool) -> Result<Job, &'static str> {
        let taken = os.list(folder).ok_or("this folder is no longer there")?;
        let is_folder = os.list(from).is_some();
        if !is_folder && os.size(from).is_none() {
            return Err("what you copied is no longer there");
        }
        // It would copy its own copy for ever.
        if is_folder && is_in(folder, from) {
            return Err("a folder cannot go into itself");
        }
        let name = free_name(split(from).1, &taken);
        let (from, to) = (String::from(from), join(folder, &name));
        let mut todo = Vec::new();
        if move_it {
            todo.push(Step::Clear(from.clone()));
        }
        todo.push(if is_folder { Step::CopyFolder(from, to) } else { Step::Copy(from, to, 0) });
        Ok(Job { verb: if move_it { Verb::Move } else { Verb::Copy }, name, bytes: 0, todo })
    }

    pub fn delete(path: &str) -> Job {
        let name = String::from(split(path).1);
        Job { verb: Verb::Delete, name, bytes: 0, todo: alloc::vec![Step::Clear(String::from(path))] }
    }

    /// One step; false when all is done. An error ends the job: what was
    /// copied before stays, what was to be moved is not deleted.
    pub fn step(&mut self, os: &mut dyn Os) -> Result<bool, &'static str> {
        let Some(step) = self.todo.pop() else { return Ok(false) };
        let why = jrt::sys::error_text;
        match step {
            Step::CopyFolder(from, to) => {
                let inside = os.list(&from).ok_or("a folder could not be read")?;
                os.make_folder(&to).map_err(why)?;
                for name in inside.iter().rev() {
                    self.todo.push(match name.strip_suffix('/') {
                        Some(n) => Step::CopyFolder(join(&from, n), join(&to, n)),
                        None => Step::Copy(join(&from, name), join(&to, name), 0),
                    });
                }
            }
            Step::Copy(from, to, at) => {
                if at == 0 && os.size(&to).is_some() {
                    return Err(why(-3));
                }
                let copied = match os.read_at(&from, at, CHUNK) {
                    Some(b) => os.append(&to, &b).map(|()| b.len()).map_err(why),
                    None => Err("a file could not be read"),
                };
                match copied {
                    Ok(n) => {
                        self.bytes += n as u64;
                        if n == CHUNK {
                            self.todo.push(Step::Copy(from, to, at + n as u32));
                        }
                    }
                    Err(e) => {
                        // Half a file would pass for a whole one.
                        let _ = os.delete(&to);
                        return Err(e);
                    }
                }
            }
            Step::Clear(path) => match os.list(&path) {
                Some(inside) => {
                    self.todo.push(Step::Delete(path.clone()));
                    for name in inside.iter().rev() {
                        self.todo.push(match name.strip_suffix('/') {
                            Some(n) => Step::Clear(join(&path, n)),
                            None => Step::Delete(join(&path, name)),
                        });
                    }
                }
                None => os.delete(&path).map_err(why)?,
            },
            Step::Delete(path) => os.delete(&path).map_err(why)?,
        }
        Ok(!self.todo.is_empty())
    }

    /// Stops it: a file copied in part goes.
    pub fn stop(self, os: &mut dyn Os) {
        if let Some(Step::Copy(_, to, 1..)) = self.todo.last() {
            let _ = os.delete(to);
        }
    }
}

/// Whether `path` is `folder` or in it (as on a stick, whatever the case).
pub fn is_in(path: &str, folder: &str) -> bool {
    let (path, folder) = (path.to_lowercase(), folder.to_lowercase());
    path.strip_prefix(folder.trim_end_matches('/')).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    fn run(mut job: Job, os: &mut Fake) -> Result<(), &'static str> {
        while job.step(os)? {}
        Ok(())
    }

    #[test]
    fn copies_a_folder_and_all_in_it() {
        let mut os = Fake::with(&["/h/a/", "/h/a/b/", "/h/a/empty.txt=", "/h/a/b/x.txt=hello", "/h/c/"]);
        let big = vec![7u8; CHUNK + 5];
        os.append("/h/a/big", &big).unwrap();
        let job = Job::copy(&mut os, "/h/a", "/h/c", false).unwrap();
        run(job, &mut os).unwrap();
        assert_eq!(os.text("/h/c/a/b/x.txt"), "hello");
        assert_eq!(os.size("/h/c/a/empty.txt"), Some(0));
        assert_eq!(os.read_at("/h/c/a/big", 0, CHUNK * 2).unwrap(), big);
        assert_eq!(os.text("/h/a/b/x.txt"), "hello");
        // Again: beside the first, not over it.
        let job = Job::copy(&mut os, "/h/a", "/h/c", false).unwrap();
        assert_eq!(job.name, "a 2");
        run(job, &mut os).unwrap();
        assert!(os.has("/h/c/a 2/b/x.txt"));
    }

    #[test]
    fn a_folder_does_not_go_into_itself() {
        let mut os = Fake::with(&["/h/a/", "/h/a/b/", "/h/ab/"]);
        for to in ["/h/a", "/h/a/b", "/h/A/b"] {
            assert!(Job::copy(&mut os, "/h/a", to, true).is_err(), "{to}");
        }
        assert!(Job::copy(&mut os, "/h/a", "/h/ab", true).is_ok());
        assert!(Job::copy(&mut os, "/h/gone", "/h/ab", true).is_err());
    }

    #[test]
    fn a_full_disk_loses_nothing() {
        let mut os = Fake::with(&["/h/a/", "/h/a/1.txt=first", "/h/a/2.txt=second", "/s/"]);
        os.room = 6;
        let job = Job::copy(&mut os, "/h/a", "/s", true).unwrap();
        assert_eq!(run(job, &mut os), Err("the disk is full"));
        assert!(os.has("/h/a/1.txt") && os.has("/h/a/2.txt"), "nothing moved is deleted");
        assert!(os.has("/s/a/1.txt") && !os.has("/s/a/2.txt"), "and no half file is left");
        // With room it moves.
        os.room = 1000;
        let job = Job::copy(&mut os, "/h/a", "/s", true).unwrap();
        run(job, &mut os).unwrap();
        assert!(!os.has("/h/a") && os.text("/s/a 2/2.txt") == "second");
    }

    #[test]
    fn deletes_what_is_in_a_folder_first() {
        let mut os = Fake::with(&["/h/", "/h/a/", "/h/a/b/", "/h/a/b/c/", "/h/a/b/x=1", "/h/a/y=2", "/h/z=3"]);
        run(Job::delete("/h/a"), &mut os).unwrap();
        assert!(!os.has("/h/a") && os.has("/h/z"));
        run(Job::delete("/h/z"), &mut os).unwrap();
        assert_eq!(os.list("/h").unwrap().len(), 0);
    }

    #[test]
    fn stopping_leaves_no_half_file() {
        let mut os = Fake::with(&["/h/", "/s/"]);
        os.append("/h/big", &vec![1; CHUNK * 3]).unwrap();
        let mut job = Job::copy(&mut os, "/h/big", "/s", true).unwrap();
        assert_eq!(job.step(&mut os), Ok(true));
        assert!(os.has("/s/big"));
        job.stop(&mut os);
        assert!(!os.has("/s/big") && os.has("/h/big"));
    }
}
