//! Tokens to the program tree (recursive descent).

use crate::ast::*;
use crate::lexer::{Tok, Token};
use crate::Error;

pub fn parse(tokens: &[Token]) -> Result<Program, Error> {
    let mut p = Parser { tokens, pos: 0 };
    let mut program = Program { functions: Vec::new(), consts: Vec::new(), globals: Vec::new() };
    while p.peek() != &Tok::Eof {
        let (line, column) = p.here();
        match p.peek() {
            Tok::Const => {
                p.bump();
                let name = p.ident()?;
                p.expect(Tok::Colon)?;
                let (tl, tc) = p.here();
                if p.ty()? != Type::Int {
                    return Err(Error::new(tl, tc, "a constant is an int"));
                }
                p.expect(Tok::Assign)?;
                let negative = p.peek() == &Tok::Minus;
                if negative {
                    p.bump();
                }
                let value = match p.peek() {
                    Tok::Int(n) => *n,
                    _ => return p.error("a number"),
                };
                p.bump();
                p.expect(Tok::Semi)?;
                program.consts.push(Const { name, value: if negative { -value } else { value }, line, column });
            }
            Tok::Var => {
                p.bump();
                let name = p.ident()?;
                p.expect(Tok::Colon)?;
                let ty = p.ty()?;
                p.expect(Tok::Semi)?;
                program.globals.push(Global { name, ty, line, column });
            }
            _ => program.functions.push(p.function()?),
        }
    }
    Ok(program)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        &self.tokens[self.pos].tok
    }

    fn here(&self) -> (usize, usize) {
        let t = &self.tokens[self.pos];
        (t.line, t.column)
    }

    fn bump(&mut self) -> &'a Token {
        let t = &self.tokens[self.pos];
        if t.tok != Tok::Eof {
            self.pos += 1;
        }
        t
    }

    fn error<T>(&self, what: &str) -> Result<T, Error> {
        let (l, c) = self.here();
        let found = match self.peek() {
            Tok::Eof => "end of file".to_string(),
            Tok::Ident(s) => format!("`{s}`"),
            Tok::Int(n) => format!("`{n}`"),
            Tok::Str(_) => "a string".to_string(),
            t => format!("`{}`", symbol(t)),
        };
        Err(Error::new(l, c, format!("expected {what}, found {found}")))
    }

    fn expect(&mut self, tok: Tok) -> Result<(), Error> {
        if *self.peek() == tok {
            self.bump();
            Ok(())
        } else {
            self.error(&format!("`{}`", symbol(&tok)))
        }
    }

    fn ident(&mut self) -> Result<String, Error> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                Ok(s)
            }
            _ => self.error("a name"),
        }
    }

    fn ty(&mut self) -> Result<Type, Error> {
        let (l, c) = self.here();
        let name = self.ident()?;
        match name.as_str() {
            "int" => Ok(Type::Int),
            "bool" => Ok(Type::Bool),
            "text" => Ok(Type::Text),
            "bytes" => Ok(Type::Bytes),
            _ => Err(Error::new(l, c, format!("unknown type `{name}`"))),
        }
    }

    fn function(&mut self) -> Result<Function, Error> {
        let (line, column) = self.here();
        self.expect(Tok::Fn)?;
        let name = self.ident()?;
        self.expect(Tok::LParen)?;
        let mut params = Vec::new();
        while self.peek() != &Tok::RParen {
            let pname = self.ident()?;
            self.expect(Tok::Colon)?;
            params.push((pname, self.ty()?));
            if self.peek() != &Tok::RParen {
                self.expect(Tok::Comma)?;
            }
        }
        self.bump();
        let ret = if self.peek() == &Tok::Arrow {
            self.bump();
            self.ty()?
        } else {
            Type::Unit
        };
        let body = self.block()?;
        Ok(Function { name, params, ret, body, line, column })
    }

    fn block(&mut self) -> Result<Vec<Stmt>, Error> {
        self.expect(Tok::LBrace)?;
        let mut stmts = Vec::new();
        while self.peek() != &Tok::RBrace {
            if self.peek() == &Tok::Eof {
                return self.error("`}`");
            }
            stmts.push(self.stmt()?);
        }
        self.bump();
        Ok(stmts)
    }

    fn stmt(&mut self) -> Result<Stmt, Error> {
        let (line, column) = self.here();
        match self.peek() {
            Tok::Let => {
                self.bump();
                let mutable = if self.peek() == &Tok::Mut {
                    self.bump();
                    true
                } else {
                    false
                };
                let name = self.ident()?;
                self.expect(Tok::Colon)?;
                let ty = self.ty()?;
                self.expect(Tok::Assign)?;
                let value = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::Let { name, mutable, ty, value, line, column })
            }
            Tok::If => {
                self.bump();
                let cond = self.expr()?;
                let then = self.block()?;
                let otherwise = if self.peek() == &Tok::Else {
                    self.bump();
                    if self.peek() == &Tok::If {
                        Some(vec![self.stmt()?]) // else if
                    } else {
                        Some(self.block()?)
                    }
                } else {
                    None
                };
                Ok(Stmt::If { cond, then, otherwise })
            }
            Tok::While => {
                self.bump();
                let cond = self.expr()?;
                let body = self.block()?;
                Ok(Stmt::While { cond, body })
            }
            Tok::Return => {
                self.bump();
                let value = if self.peek() == &Tok::Semi { None } else { Some(self.expr()?) };
                self.expect(Tok::Semi)?;
                Ok(Stmt::Return { value, line, column })
            }
            Tok::Ident(name) if self.tokens[self.pos + 1].tok == Tok::LBracket => {
                let name = name.clone();
                let e = self.expr()?;
                if self.peek() != &Tok::Assign {
                    self.expect(Tok::Semi)?;
                    return Ok(Stmt::Expr(e));
                }
                self.bump();
                let index = match e.kind {
                    ExprKind::Index(base, index) if base.kind == ExprKind::Name(name.clone()) => *index,
                    _ => return Err(Error::new(line, column, "only `name[index] = value` can change a byte")),
                };
                let value = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::IndexAssign { name, index, value, line, column })
            }
            Tok::Ident(name) if self.tokens[self.pos + 1].tok == Tok::Assign => {
                let name = name.clone();
                self.bump();
                self.bump();
                let value = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::Assign { name, value, line, column })
            }
            _ => {
                let e = self.expr()?;
                self.expect(Tok::Semi)?;
                Ok(Stmt::Expr(e))
            }
        }
    }

    fn expr(&mut self) -> Result<Expr, Error> {
        self.binary(0)
    }

    /// Precedence climbing: `||` < `&&` < `== !=` < `< <= > >=` < `+ -` < `* / %`.
    fn binary(&mut self, min: u8) -> Result<Expr, Error> {
        let mut lhs = self.unary()?;
        loop {
            let (op, prec) = match self.peek() {
                Tok::OrOr => (BinOp::Or, 1),
                Tok::AndAnd => (BinOp::And, 2),
                Tok::EqEq => (BinOp::Eq, 3),
                Tok::Ne => (BinOp::Ne, 3),
                Tok::Lt => (BinOp::Lt, 4),
                Tok::Le => (BinOp::Le, 4),
                Tok::Gt => (BinOp::Gt, 4),
                Tok::Ge => (BinOp::Ge, 4),
                Tok::Plus => (BinOp::Add, 5),
                Tok::Minus => (BinOp::Sub, 5),
                Tok::Star => (BinOp::Mul, 6),
                Tok::Slash => (BinOp::Div, 6),
                Tok::Percent => (BinOp::Rem, 6),
                _ => break,
            };
            if prec < min {
                break;
            }
            let (line, column) = self.here();
            self.bump();
            let rhs = self.binary(prec + 1)?;
            lhs = Expr { kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), line, column };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, Error> {
        let (line, column) = self.here();
        let op = match self.peek() {
            Tok::Minus => UnOp::Neg,
            Tok::Bang => UnOp::Not,
            _ => return self.primary(),
        };
        self.bump();
        let e = self.unary()?;
        Ok(Expr { kind: ExprKind::Unary(op, Box::new(e)), line, column })
    }

    fn primary(&mut self) -> Result<Expr, Error> {
        let (line, column) = self.here();
        let kind = match self.peek().clone() {
            Tok::Int(n) => {
                self.bump();
                ExprKind::Int(n)
            }
            Tok::True => {
                self.bump();
                ExprKind::Bool(true)
            }
            Tok::False => {
                self.bump();
                ExprKind::Bool(false)
            }
            Tok::Str(s) => {
                self.bump();
                ExprKind::Str(s)
            }
            Tok::LParen => {
                self.bump();
                let e = self.expr()?;
                self.expect(Tok::RParen)?;
                return Ok(e);
            }
            Tok::Ident(name) => {
                self.bump();
                if self.peek() == &Tok::LParen {
                    self.bump();
                    let mut args = Vec::new();
                    while self.peek() != &Tok::RParen {
                        args.push(self.expr()?);
                        if self.peek() != &Tok::RParen {
                            self.expect(Tok::Comma)?;
                        }
                    }
                    self.bump();
                    ExprKind::Call(name, args)
                } else {
                    ExprKind::Name(name)
                }
            }
            _ => return self.error("an expression"),
        };
        let mut e = Expr { kind, line, column };
        while self.peek() == &Tok::LBracket {
            let (line, column) = self.here();
            self.bump();
            let index = self.expr()?;
            self.expect(Tok::RBracket)?;
            e = Expr { kind: ExprKind::Index(Box::new(e), Box::new(index)), line, column };
        }
        Ok(e)
    }
}

fn symbol(t: &Tok) -> &'static str {
    match t {
        Tok::Fn => "fn",
        Tok::Const => "const",
        Tok::Var => "var",
        Tok::LBracket => "[",
        Tok::RBracket => "]",
        Tok::Let => "let",
        Tok::Mut => "mut",
        Tok::If => "if",
        Tok::Else => "else",
        Tok::While => "while",
        Tok::Return => "return",
        Tok::True => "true",
        Tok::False => "false",
        Tok::LParen => "(",
        Tok::RParen => ")",
        Tok::LBrace => "{",
        Tok::RBrace => "}",
        Tok::Comma => ",",
        Tok::Colon => ":",
        Tok::Semi => ";",
        Tok::Arrow => "->",
        Tok::Plus => "+",
        Tok::Minus => "-",
        Tok::Star => "*",
        Tok::Slash => "/",
        Tok::Percent => "%",
        Tok::Bang => "!",
        Tok::Assign => "=",
        Tok::EqEq => "==",
        Tok::Ne => "!=",
        Tok::Lt => "<",
        Tok::Le => "<=",
        Tok::Gt => ">",
        Tok::Ge => ">=",
        Tok::AndAnd => "&&",
        Tok::OrOr => "||",
        Tok::Ident(_) | Tok::Int(_) | Tok::Str(_) | Tok::Eof => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    fn p(src: &str) -> Result<Program, Error> {
        parse(&lex(src).unwrap())
    }

    #[test]
    fn parses_count_program() {
        let prog = p(include_str!("../../programs/count.jl")).unwrap();
        assert_eq!(prog.functions.len(), 2);
        let sq = &prog.functions[0];
        assert_eq!(sq.name, "square");
        assert_eq!(sq.params, vec![("x".to_string(), Type::Int)]);
        assert_eq!(sq.ret, Type::Int);
        let main = &prog.functions[1];
        assert_eq!(main.ret, Type::Unit);
        assert!(matches!(main.body[0], Stmt::Let { mutable: true, ty: Type::Int, .. }));
        assert!(matches!(main.body[1], Stmt::While { .. }));
    }

    #[test]
    fn precedence() {
        let prog = p("fn main() { let x: bool = 1 + 2 * 3 == 7 && !false; }").unwrap();
        let Stmt::Let { value, .. } = &prog.functions[0].body[0] else { panic!() };
        // (( 1 + (2 * 3) ) == 7) && (!false)
        let ExprKind::Binary(BinOp::And, l, r) = &value.kind else { panic!("{value:?}") };
        assert!(matches!(r.kind, ExprKind::Unary(UnOp::Not, _)));
        let ExprKind::Binary(BinOp::Eq, l2, _) = &l.kind else { panic!() };
        let ExprKind::Binary(BinOp::Add, _, m) = &l2.kind else { panic!() };
        assert!(matches!(m.kind, ExprKind::Binary(BinOp::Mul, _, _)));
    }

    #[test]
    fn syntax_error_position() {
        let e = p("fn main() {\n    let x: int = ;\n}").unwrap_err();
        assert_eq!(e, Error::new(2, 18, "expected an expression, found `;`"));
        let e = p("fn main() {\n  print(\"a\")\n}").unwrap_err();
        assert_eq!(e, Error::new(3, 1, "expected `;`, found `}`"));
        let e = p("fn f(x: float) {}").unwrap_err();
        assert_eq!(e, Error::new(1, 9, "unknown type `float`"));
    }
}
