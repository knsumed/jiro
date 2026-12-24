//! Type checking and the other rules of jinx-lang stage 0.

use std::collections::HashMap;

use crate::ast::*;
use crate::Error;

/// Built-in functions: name, parameter types, return type. `len` takes a
/// text or bytes value; it is checked on its own.
pub const BUILTINS: [(&str, &[Type], Type); 29] = [
    ("print", &[Type::Text], Type::Unit),
    ("print_int", &[Type::Int], Type::Unit),
    ("exit", &[Type::Int], Type::Unit),
    ("len", &[Type::Text], Type::Int),
    ("alloc", &[Type::Int], Type::Bytes),
    ("get_int", &[Type::Bytes, Type::Int], Type::Int),
    ("set_int", &[Type::Bytes, Type::Int, Type::Int], Type::Unit),
    ("print_bytes", &[Type::Bytes, Type::Int, Type::Int], Type::Unit),
    ("to_text", &[Type::Bytes], Type::Text),
    ("file_size", &[Type::Text], Type::Int),
    ("read_file", &[Type::Text, Type::Bytes], Type::Int),
    ("write_file", &[Type::Text, Type::Bytes, Type::Int], Type::Int),
    ("args", &[], Type::Text),
    ("yield", &[], Type::Unit),
    ("sleep", &[Type::Int], Type::Unit),
    ("time", &[], Type::Int),
    ("spawn", &[Type::Text, Type::Text], Type::Int),
    ("wait", &[Type::Int], Type::Int),
    ("sound", &[Type::Bytes, Type::Int], Type::Int),
    ("window", &[Type::Int, Type::Int, Type::Text], Type::Int),
    ("draw", &[Type::Bytes], Type::Int),
    ("event", &[], Type::Int),
    ("connect", &[Type::Text, Type::Int], Type::Int),
    ("send", &[Type::Int, Type::Bytes, Type::Int], Type::Int),
    ("receive", &[Type::Int, Type::Bytes], Type::Int),
    ("close", &[Type::Int], Type::Unit),
    ("ping", &[Type::Text], Type::Int),
    ("net_status", &[], Type::Int),
    ("connect_tls", &[Type::Text, Type::Int], Type::Int),
];

struct Signature {
    params: Vec<Type>,
    ret: Type,
}

pub fn check(program: &Program) -> Result<(), Error> {
    let mut sigs: HashMap<&str, Signature> = HashMap::new();
    for (name, params, ret) in BUILTINS {
        sigs.insert(name, Signature { params: params.to_vec(), ret });
    }
    let mut names: HashMap<&str, Name> = HashMap::new();
    for c in &program.consts {
        if names.insert(&c.name, Name::Const).is_some() {
            return Err(Error::new(c.line, c.column, format!("`{}` is defined twice", c.name)));
        }
    }
    for g in &program.globals {
        if names.insert(&g.name, Name::Global(g.ty)).is_some() {
            return Err(Error::new(g.line, g.column, format!("`{}` is defined twice", g.name)));
        }
    }
    for f in &program.functions {
        if sigs.contains_key(f.name.as_str()) {
            return Err(Error::new(f.line, f.column, format!("function `{}` is defined twice", f.name)));
        }
        sigs.insert(&f.name, Signature { params: f.params.iter().map(|p| p.1).collect(), ret: f.ret });
    }
    match program.functions.iter().find(|f| f.name == "main") {
        None => return Err(Error::new(1, 1, "no `main` function")),
        Some(m) if !m.params.is_empty() || m.ret != Type::Unit => {
            return Err(Error::new(m.line, m.column, "`main` takes nothing and returns nothing"))
        }
        Some(_) => {}
    }
    for f in &program.functions {
        let mut c = Checker { sigs: &sigs, names: &names, scopes: vec![HashMap::new()], ret: f.ret };
        for (name, ty) in &f.params {
            c.scopes[0].insert(name.clone(), (*ty, false));
        }
        c.block(&f.body)?;
        if f.ret != Type::Unit && !always_returns(&f.body) {
            return Err(Error::new(
                f.line,
                f.column,
                format!("function `{}` must end with `return` of a {}", f.name, f.ret.name()),
            ));
        }
    }
    Ok(())
}

fn always_returns(body: &[Stmt]) -> bool {
    match body.last() {
        Some(Stmt::Return { .. }) => true,
        Some(Stmt::If { then, otherwise: Some(e), .. }) => always_returns(then) && always_returns(e),
        _ => false,
    }
}

/// A top-level name.
#[derive(Clone, Copy)]
enum Name {
    Const,
    Global(Type),
}

struct Checker<'a> {
    sigs: &'a HashMap<&'a str, Signature>,
    names: &'a HashMap<&'a str, Name>,
    /// name -> (type, mutable), innermost scope last
    scopes: Vec<HashMap<String, (Type, bool)>>,
    ret: Type,
}

impl Checker<'_> {
    /// (type, can change): locals first, then globals and constants.
    fn lookup(&self, name: &str) -> Option<(Type, bool)> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied()).or_else(|| match self.names.get(name) {
            Some(Name::Global(t)) => Some((*t, true)),
            Some(Name::Const) => Some((Type::Int, false)),
            None => None,
        })
    }

    fn is_const(&self, name: &str) -> bool {
        self.scopes.iter().all(|s| !s.contains_key(name)) && matches!(self.names.get(name), Some(Name::Const))
    }

    fn block(&mut self, stmts: &[Stmt]) -> Result<(), Error> {
        self.scopes.push(HashMap::new());
        for s in stmts {
            self.stmt(s)?;
        }
        self.scopes.pop();
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(), Error> {
        match s {
            Stmt::Let { name, mutable, ty, value, .. } => {
                self.expect(value, *ty)?;
                self.scopes.last_mut().unwrap().insert(name.clone(), (*ty, *mutable));
            }
            Stmt::Assign { name, value, line, column } => match self.lookup(name) {
                None => return Err(Error::new(*line, *column, format!("unknown name `{name}`"))),
                Some((_, false)) if self.is_const(name) => {
                    return Err(Error::new(*line, *column, format!("`{name}` cannot change: it is a constant")))
                }
                Some((_, false)) => {
                    return Err(Error::new(
                        *line,
                        *column,
                        format!("`{name}` cannot change: declare it with `let mut`"),
                    ))
                }
                Some((ty, true)) => self.expect(value, ty)?,
            },
            Stmt::IndexAssign { name, index, value, line, column } => {
                match self.lookup(name) {
                    None => return Err(Error::new(*line, *column, format!("unknown name `{name}`"))),
                    Some((Type::Bytes, _)) => {}
                    Some((t, _)) => {
                        return Err(Error::new(
                            *line,
                            *column,
                            format!("only bytes can change: `{name}` is {}", t.name()),
                        ))
                    }
                }
                self.expect(index, Type::Int)?;
                self.expect(value, Type::Int)?;
            }
            Stmt::If { cond, then, otherwise } => {
                self.expect(cond, Type::Bool)?;
                self.block(then)?;
                if let Some(e) = otherwise {
                    self.block(e)?;
                }
            }
            Stmt::While { cond, body } => {
                self.expect(cond, Type::Bool)?;
                self.block(body)?;
            }
            Stmt::Return { value, line, column } => match (value, self.ret) {
                (None, Type::Unit) => {}
                (None, ty) => {
                    return Err(Error::new(*line, *column, format!("`return` needs a {}", ty.name())))
                }
                (Some(v), Type::Unit) => {
                    return Err(Error::new(v.line, v.column, "this function returns nothing"))
                }
                (Some(v), ty) => self.expect(v, ty)?,
            },
            Stmt::Expr(e) => {
                self.expr(e)?;
            }
        }
        Ok(())
    }

    fn expect(&self, e: &Expr, want: Type) -> Result<(), Error> {
        let got = self.expr(e)?;
        if got != want {
            return Err(Error::new(e.line, e.column, format!("expected {}, found {}", want.name(), got.name())));
        }
        Ok(())
    }

    fn expr(&self, e: &Expr) -> Result<Type, Error> {
        let err = |m: String| Err(Error::new(e.line, e.column, m));
        match &e.kind {
            ExprKind::Int(_) => Ok(Type::Int),
            ExprKind::Bool(_) => Ok(Type::Bool),
            ExprKind::Str(_) => Ok(Type::Text),
            ExprKind::Name(n) => match self.lookup(n) {
                Some((t, _)) => Ok(t),
                None => err(format!("unknown name `{n}`")),
            },
            ExprKind::Call(name, args) if name == "len" && args.len() == 1 => match self.expr(&args[0])? {
                Type::Text | Type::Bytes => Ok(Type::Int),
                t => Err(Error::new(args[0].line, args[0].column, format!("expected text or bytes, found {}", t.name()))),
            },
            ExprKind::Index(x, i) => {
                let t = self.expr(x)?;
                if t != Type::Text && t != Type::Bytes {
                    return Err(Error::new(x.line, x.column, format!("expected text or bytes, found {}", t.name())));
                }
                self.expect(i, Type::Int)?;
                Ok(Type::Int)
            }
            ExprKind::Call(name, args) => {
                let Some(sig) = self.sigs.get(name.as_str()) else {
                    return err(format!("unknown function `{name}`"));
                };
                if args.len() != sig.params.len() {
                    return err(format!(
                        "`{name}` takes {} argument(s), {} given",
                        sig.params.len(),
                        args.len()
                    ));
                }
                for (a, t) in args.iter().zip(&sig.params) {
                    self.expect(a, *t)?;
                }
                Ok(sig.ret)
            }
            ExprKind::Unary(UnOp::Neg, x) => self.expect(x, Type::Int).map(|_| Type::Int),
            ExprKind::Unary(UnOp::Not, x) => self.expect(x, Type::Bool).map(|_| Type::Bool),
            ExprKind::Binary(op, l, r) => {
                use BinOp::*;
                match op {
                    Add | Sub | Mul | Div | Rem => {
                        self.expect(l, Type::Int)?;
                        self.expect(r, Type::Int)?;
                        Ok(Type::Int)
                    }
                    Lt | Le | Gt | Ge => {
                        self.expect(l, Type::Int)?;
                        self.expect(r, Type::Int)?;
                        Ok(Type::Bool)
                    }
                    And | Or => {
                        self.expect(l, Type::Bool)?;
                        self.expect(r, Type::Bool)?;
                        Ok(Type::Bool)
                    }
                    Eq | Ne => {
                        let lt = self.expr(l)?;
                        if lt != Type::Int && lt != Type::Bool {
                            return err(format!("cannot compare {} values", lt.name()));
                        }
                        self.expect(r, lt)?;
                        Ok(Type::Bool)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lexer::lex, parser::parse};

    fn c(src: &str) -> Result<(), Error> {
        check(&parse(&lex(src).unwrap()).unwrap())
    }

    #[test]
    fn sample_programs_pass() {
        c(include_str!("../../programs/hello.jl")).unwrap();
        c(include_str!("../../programs/count.jl")).unwrap();
        c(include_str!("../../programs/crash.jl")).unwrap();
    }

    #[test]
    fn bytes_globals_consts() {
        c("const N: int = -2; var g: bytes; fn main() { g = alloc(4); g[0] = N; let t: text = \"x\"; print_int(t[0] + len(g) + len(t)); }").unwrap();
        assert_eq!(c("const N: int = 1; fn main() { N = 2; }").unwrap_err(), Error::new(1, 31, "`N` cannot change: it is a constant"));
        assert_eq!(c("fn main() { let t: text = \"x\"; t[0] = 1; }").unwrap_err(), Error::new(1, 32, "only bytes can change: `t` is text"));
        assert_eq!(c("fn main() { print_int(len(1)); }").unwrap_err(), Error::new(1, 27, "expected text or bytes, found int"));
        assert_eq!(c("fn main() { print_int(5[0]); }").unwrap_err(), Error::new(1, 23, "expected text or bytes, found int"));
        assert_eq!(c("var a: int; var a: bool; fn main() { }").unwrap_err(), Error::new(1, 13, "`a` is defined twice"));
        assert_eq!(c("fn main() { let b: bytes = alloc(1); let x: bool = b == b; }").unwrap_err().message, "cannot compare bytes values");
    }

    #[test]
    fn type_mismatch() {
        assert_eq!(
            c("fn main() {\n  let x: int = true;\n}").unwrap_err(),
            Error::new(2, 16, "expected int, found bool")
        );
        assert_eq!(c("fn main() { print(5); }").unwrap_err(), Error::new(1, 19, "expected text, found int"));
        assert_eq!(c("fn main() { if 1 { } }").unwrap_err(), Error::new(1, 16, "expected bool, found int"));
        assert_eq!(
            c("fn main() { let b: bool = \"a\" == \"a\"; }").unwrap_err(),
            Error::new(1, 31, "cannot compare text values")
        );
    }

    #[test]
    fn assign_to_immutable() {
        assert_eq!(
            c("fn main() { let x: int = 1; x = 2; }").unwrap_err(),
            Error::new(1, 29, "`x` cannot change: declare it with `let mut`")
        );
        c("fn main() { let mut x: int = 1; x = 2; }").unwrap();
    }

    #[test]
    fn unknown_name() {
        assert_eq!(c("fn main() { print_int(y); }").unwrap_err(), Error::new(1, 23, "unknown name `y`"));
        assert_eq!(c("fn main() { foo(); }").unwrap_err(), Error::new(1, 13, "unknown function `foo`"));
        // a name declared inside a block is gone after it
        assert_eq!(
            c("fn main() { if true { let a: int = 1; } print_int(a); }").unwrap_err().message,
            "unknown name `a`"
        );
    }

    #[test]
    fn wrong_arg_count() {
        assert_eq!(
            c("fn f(a: int, b: int) {} fn main() { f(1); }").unwrap_err(),
            Error::new(1, 37, "`f` takes 2 argument(s), 1 given")
        );
    }

    #[test]
    fn missing_main() {
        assert_eq!(c("fn start() {}").unwrap_err().message, "no `main` function");
        assert_eq!(c("fn main() -> int { return 1; }").unwrap_err().message, "`main` takes nothing and returns nothing");
    }

    #[test]
    fn missing_return() {
        assert_eq!(
            c("fn f() -> int { let a: int = 1; } fn main() {}").unwrap_err(),
            Error::new(1, 1, "function `f` must end with `return` of a int")
        );
        c("fn f(x: int) -> int { if x > 0 { return 1; } else { return 2; } } fn main() {}").unwrap();
        assert_eq!(c("fn f() -> int { return; } fn main() {}").unwrap_err().message, "`return` needs a int");
        assert_eq!(c("fn main() { return 3; }").unwrap_err().message, "this function returns nothing");
    }

    #[test]
    fn defined_twice() {
        assert_eq!(c("fn main() {} fn main() {}").unwrap_err().message, "function `main` is defined twice");
        assert_eq!(c("fn print(t: text) {} fn main() {}").unwrap_err().message, "function `print` is defined twice");
    }
}
