//! Tab completion of a word against a list of candidates.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    /// No candidate starts with the word.
    None,
    /// Exactly one match: `out[..n]` is the rest of it plus a space.
    Unique(usize),
    /// Several matches sharing more than the word: `out[..n]` is the shared part.
    Prefix(usize),
    /// Several matches and nothing more to add: list them.
    Ambiguous,
}

/// Completes `word` against `candidates`, writing the text to insert into `out`.
pub fn complete(word: &str, candidates: &[&str], out: &mut [u8]) -> Completion {
    if out.is_empty() {
        return Completion::None;
    }
    let mut matches = candidates.iter().filter(|c| c.starts_with(word));
    let Some(first) = matches.next() else {
        return Completion::None;
    };
    // Longest prefix shared by every match.
    let mut shared = first.len();
    let mut count = 1;
    for m in matches {
        count += 1;
        shared = first.bytes().zip(m.bytes()).take(shared).take_while(|(a, b)| a == b).count();
    }
    // Two letters may start with the same byte.
    let rest = &first[word.len()..first.floor_char_boundary(shared)];
    if count == 1 {
        let n = rest.floor_char_boundary(out.len() - 1);
        out[..n].copy_from_slice(&rest.as_bytes()[..n]);
        out[n] = b' ';
        Completion::Unique(n + 1)
    } else if !rest.is_empty() {
        let n = rest.floor_char_boundary(out.len());
        out[..n].copy_from_slice(&rest.as_bytes()[..n]);
        Completion::Prefix(n)
    } else {
        Completion::Ambiguous
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMDS: [&str; 4] = ["help", "clear", "about", "history"];

    fn run(word: &str, cands: &[&str]) -> (Completion, String) {
        let mut out = [0u8; 80];
        let c = complete(word, cands, &mut out);
        let n = match c {
            Completion::Unique(n) | Completion::Prefix(n) => n,
            _ => 0,
        };
        (c, String::from_utf8(out[..n].to_vec()).unwrap())
    }

    #[test]
    fn unique_completes_with_space() {
        assert_eq!(run("hel", &CMDS), (Completion::Unique(2), "p ".into()));
        assert_eq!(run("", &["about"]), (Completion::Unique(6), "about ".into()));
    }

    #[test]
    fn common_prefix() {
        assert_eq!(run("h", &CMDS), (Completion::Ambiguous, "".into()));
        assert_eq!(run("h", &["history", "historian"]), (Completion::Prefix(5), "istor".into()));
    }

    #[test]
    fn letters_stay_whole() {
        // é and è start with the same byte.
        assert_eq!(run("p", &["pré", "prè"]), (Completion::Prefix(1), "r".into()));
        assert_eq!(run("pr", &["pré", "prè"]), (Completion::Ambiguous, "".into()));
        assert_eq!(run("é", &["été"]), (Completion::Unique(4), "té ".into()));
    }

    #[test]
    fn no_match() {
        assert_eq!(run("x", &CMDS), (Completion::None, "".into()));
    }

    #[test]
    fn exact_word_with_longer_match_is_ambiguous() {
        assert_eq!(run("run", &["run", "runner"]), (Completion::Ambiguous, "".into()));
    }
}
