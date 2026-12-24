//! The names in glibc's `locale-archive`, the one file `localedef` puts all
//! its locales in unless it is told to make a folder for each.

const MAGIC: u32 = 0xde02_0109;
/// The head, up to where the names are and how many bytes they take.
const HEAD: usize = 28;
/// The names looked at: all of glibc's locales take a fifth of it.
const NAMES_MAX: usize = 64 << 10;

/// Whether the archive that `read` reads (from an offset, how much it got)
/// has a locale called `name`.
pub fn in_archive(name: &str, mut read: impl FnMut(u32, &mut [u8]) -> Option<usize>) -> bool {
    let mut b = [0u8; 512];
    if read(0, &mut b[..HEAD]) != Some(HEAD) {
        return false;
    }
    let word = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    // One byte early, for a zero before the first name as before the others.
    let (start, mut left) = (word(20).checked_sub(1), (word(24) as usize).min(NAMES_MAX) + 1);
    let (Some(mut at), MAGIC) = (start, word(0)) else { return false };
    let step = b.len() - (name.len() + 1);
    let mut first = true;
    loop {
        let n = left.min(b.len());
        let Some(got) = read(at, &mut b[..n]) else { return false };
        if core::mem::take(&mut first) {
            b[0] = 0;
        }
        let here = |w: &[u8]| w[0] == 0 && w[1..].starts_with(name.as_bytes()) && w[w.len() - 1] == 0;
        if b[..got.min(n)].windows(name.len() + 2).any(here) {
            return true;
        }
        if got < n || n == left {
            return false;
        }
        // The end of this piece is read again: a name may go on in the next.
        let Some(next) = at.checked_add(step as u32) else { return false };
        (at, left) = (next, left - step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An archive with these names at `at`, `len` bytes of them by its head.
    fn archive(names: &str, at: u32, len: u32) -> Vec<u8> {
        let mut b = vec![0xAA; at as usize];
        for (i, w) in [MAGIC, 0, 56, 3, 907, at, len].iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        b.extend(names.bytes());
        b
    }

    fn has(b: &[u8], name: &str) -> bool {
        in_archive(name, |at, buf| {
            let from = b.get(at as usize..)?;
            let n = from.len().min(buf.len());
            buf[..n].copy_from_slice(&from[..n]);
            Some(n)
        })
    }

    #[test]
    fn a_locale_is_found_by_its_whole_name() {
        let names = "de_DE.utf8\0fr_FR.utf8\0es_ES.utf8\0";
        let b = archive(names, 100, names.len() as u32);
        for l in ["de_DE.utf8", "fr_FR.utf8", "es_ES.utf8"] {
            assert!(has(&b, l), "{l}");
        }
        for l in ["fr_FR", "FR.utf8", "fr_BE.utf8", "e_DE.utf8"] {
            assert!(!has(&b, l), "{l}");
        }
        assert!(!has(&archive(names, 100, 11), "fr_FR.utf8"), "past the names");
        // Wherever it falls in the pieces read.
        for k in 480..530 {
            let names = format!("{}\0fr_FR.utf8\0", "x".repeat(k));
            assert!(has(&archive(&names, 28, names.len() as u32), "fr_FR.utf8"), "{k}");
        }
    }

    #[test]
    fn a_hostile_archive_has_nothing() {
        let good = archive("fr_FR.utf8\0", 100, 11);
        for n in 0..good.len() {
            assert!(!has(&good[..n], "fr_FR.utf8"), "{n}");
        }
        let mut bad = good.clone();
        bad[0] = 0;
        assert!(!has(&bad, "fr_FR.utf8"));
        for (at, len) in [(0u32, 11), (u32::MAX, u32::MAX), (u32::MAX - 600, u32::MAX), (101, 0), (28, u32::MAX)] {
            let mut b = good.clone();
            b[20..24].copy_from_slice(&at.to_le_bytes());
            b[24..28].copy_from_slice(&len.to_le_bytes());
            has(&b, "it_IT.utf8");
            // A disk that always gives something: it still ends.
            let mut reads = 0;
            in_archive("it_IT.utf8", |from, buf| {
                reads += 1;
                buf.fill(1);
                if from == 0 {
                    buf.copy_from_slice(&b[..buf.len()]);
                }
                Some(buf.len())
            });
            assert!(reads < 200, "{reads}");
        }
    }
}
