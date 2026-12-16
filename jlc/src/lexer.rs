//! Source text to tokens.

use crate::Error;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i64),
    Str(String),
    Fn,
    Const,
    Var,
    Let,
    Mut,
    If,
    Else,
    While,
    Return,
    True,
    False,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Arrow,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    Assign,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
    pub column: usize,
}

pub fn lex(source: &str) -> Result<Vec<Token>, Error> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let (mut i, mut line, mut col) = (0usize, 1usize, 1usize);

    while i < chars.len() {
        let c = chars[i];
        let (tl, tc) = (line, col);
        let next = chars.get(i + 1).copied();
        // advance n chars on the same line
        let adv = |n: usize, i: &mut usize, col: &mut usize| {
            *i += n;
            *col += n;
        };
        if c == '\n' {
            i += 1;
            line += 1;
            col = 1;
            continue;
        }
        if c.is_whitespace() {
            adv(1, &mut i, &mut col);
            continue;
        }
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                adv(1, &mut i, &mut col);
            }
            continue;
        }
        let push = |tokens: &mut Vec<Token>, tok: Tok| tokens.push(Token { tok, line: tl, column: tc });

        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                adv(1, &mut i, &mut col);
            }
            let word: String = chars[start..i].iter().collect();
            let tok = match word.as_str() {
                "fn" => Tok::Fn,
                "const" => Tok::Const,
                "var" => Tok::Var,
                "let" => Tok::Let,
                "mut" => Tok::Mut,
                "if" => Tok::If,
                "else" => Tok::Else,
                "while" => Tok::While,
                "return" => Tok::Return,
                "true" => Tok::True,
                "false" => Tok::False,
                _ => Tok::Ident(word),
            };
            push(&mut tokens, tok);
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                adv(1, &mut i, &mut col);
            }
            let digits: String = chars[start..i].iter().collect();
            let value = digits
                .parse::<i64>()
                .map_err(|_| Error::new(tl, tc, format!("number too large: {digits}")))?;
            push(&mut tokens, Tok::Int(value));
            continue;
        }
        if c == '\'' {
            // Char literal: one character or escape, an int.
            let (value, len) = match (chars.get(i + 1), chars.get(i + 2)) {
                (Some('\\'), Some(&e)) => match escape(e) {
                    Some(v) => (v as i64, 2),
                    None => return Err(Error::new(line, col + 1, "unknown escape in char")),
                },
                (Some(&ch), _) if ch != '\'' && ch != '\n' && (ch as u32) < 128 => (ch as i64, 1),
                _ => return Err(Error::new(tl, tc, "bad char literal")),
            };
            if chars.get(i + 1 + len) != Some(&'\'') {
                return Err(Error::new(tl, tc, "bad char literal"));
            }
            adv(len + 2, &mut i, &mut col);
            push(&mut tokens, Tok::Int(value));
            continue;
        }
        if c == '"' {
            adv(1, &mut i, &mut col);
            let mut s = String::new();
            loop {
                match chars.get(i) {
                    None | Some('\n') => return Err(Error::new(tl, tc, "unterminated string")),
                    Some('"') => {
                        adv(1, &mut i, &mut col);
                        break;
                    }
                    Some('\\') => {
                        let e = match chars.get(i + 1).copied().and_then(escape) {
                            Some(e) => e,
                            None => return Err(Error::new(line, col, "unknown escape in string")),
                        };
                        s.push(e);
                        adv(2, &mut i, &mut col);
                    }
                    Some(&ch) => {
                        s.push(ch);
                        adv(1, &mut i, &mut col);
                    }
                }
            }
            push(&mut tokens, Tok::Str(s));
            continue;
        }
        let two = |a: char, b: char| c == a && next == Some(b);
        let (tok, len) = if two('-', '>') {
            (Tok::Arrow, 2)
        } else if two('=', '=') {
            (Tok::EqEq, 2)
        } else if two('!', '=') {
            (Tok::Ne, 2)
        } else if two('<', '=') {
            (Tok::Le, 2)
        } else if two('>', '=') {
            (Tok::Ge, 2)
        } else if two('&', '&') {
            (Tok::AndAnd, 2)
        } else if two('|', '|') {
            (Tok::OrOr, 2)
        } else {
            let t = match c {
                '(' => Tok::LParen,
                ')' => Tok::RParen,
                '{' => Tok::LBrace,
                '[' => Tok::LBracket,
                ']' => Tok::RBracket,
                '}' => Tok::RBrace,
                ',' => Tok::Comma,
                ':' => Tok::Colon,
                ';' => Tok::Semi,
                '+' => Tok::Plus,
                '-' => Tok::Minus,
                '*' => Tok::Star,
                '/' => Tok::Slash,
                '%' => Tok::Percent,
                '!' => Tok::Bang,
                '=' => Tok::Assign,
                '<' => Tok::Lt,
                '>' => Tok::Gt,
                _ => return Err(Error::new(tl, tc, format!("unexpected character '{c}'"))),
            };
            (t, 1)
        };
        push(&mut tokens, tok);
        adv(len, &mut i, &mut col);
    }
    tokens.push(Token { tok: Tok::Eof, line, column: col });
    Ok(tokens)
}

/// The character an escape (the letter after `\`) stands for.
fn escape(c: char) -> Option<char> {
    match c {
        'n' => Some('\n'),
        't' => Some('\t'),
        '0' => Some('\0'),
        '\\' => Some('\\'),
        '"' => Some('"'),
        '\'' => Some('\''),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Tok> {
        lex(s).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn char_literals() {
        assert_eq!(toks("'a' '\\n' '\\'' '\\0'"), vec![Tok::Int(97), Tok::Int(10), Tok::Int(39), Tok::Int(0), Tok::Eof]);
        assert_eq!(toks("const var [ ]"), vec![Tok::Const, Tok::Var, Tok::LBracket, Tok::RBracket, Tok::Eof]);
        assert!(lex("'ab'").is_err());
        assert!(lex("''").is_err());
    }

    #[test]
    fn tokens_and_strings() {
        assert_eq!(
            toks("fn main() -> int { let mut x: int = 42; } // done"),
            vec![
                Tok::Fn, Tok::Ident("main".into()), Tok::LParen, Tok::RParen, Tok::Arrow,
                Tok::Ident("int".into()), Tok::LBrace, Tok::Let, Tok::Mut, Tok::Ident("x".into()),
                Tok::Colon, Tok::Ident("int".into()), Tok::Assign, Tok::Int(42), Tok::Semi,
                Tok::RBrace, Tok::Eof,
            ]
        );
        assert_eq!(toks(r#""a\n\"b\"""#), vec![Tok::Str("a\n\"b\"".into()), Tok::Eof]);
        assert_eq!(toks("<= >= == != && || ! <"), vec![
            Tok::Le, Tok::Ge, Tok::EqEq, Tok::Ne, Tok::AndAnd, Tok::OrOr, Tok::Bang, Tok::Lt, Tok::Eof
        ]);
    }

    #[test]
    fn positions() {
        let t = lex("fn\n  main").unwrap();
        assert_eq!((t[1].line, t[1].column), (2, 3));
    }

    #[test]
    fn bad_escape() {
        assert_eq!(lex("  \"a\\q\"").unwrap_err(), Error::new(1, 5, "unknown escape in string"));
        assert_eq!(lex("\"abc").unwrap_err().message, "unterminated string");
        assert_eq!(lex("x # y").unwrap_err(), Error::new(1, 3, "unexpected character '#'"));
    }
}
