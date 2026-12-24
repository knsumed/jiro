//! jlc — jinx-lang compiler, stage 0.
//!
//! A scaffold written in Rust: it compiles the stage-0 subset of jinx-lang
//! to a `.jx` program for jinxed. It is replaced by a compiler written in
//! jinx-lang itself (milestone M6).

pub mod ast;
pub mod check;
pub mod codegen;
pub mod lexer;
pub mod parser;
pub mod x86;

use std::fmt;

/// A compile error at a position in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl Error {
    pub fn new(line: usize, column: usize, message: impl Into<String>) -> Error {
        Error { line, column, message: message.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

/// Compiles jinx-lang source into the bytes of a `.jx` program.
pub fn compile(source: &str) -> Result<Vec<u8>, Error> {
    let tokens = lexer::lex(source)?;
    let program = parser::parse(&tokens)?;
    check::check(&program)?;
    Ok(codegen::generate(&program))
}
