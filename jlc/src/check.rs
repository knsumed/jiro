//! Type checking and the other rules of jiro-lang stage 0.

use std::collections::HashMap;

use crate::ast::*;
use crate::Error;

/// Built-in functions: name, parameter types, return type.
pub const BUILTINS: [(&str, &[Type], Type); 3] = [
    ("print", &[Type::Text], Type::Unit),
    ("print_int", &[Type::Int], Type::Unit),
    ("exit", &[Type::Int], Type::Unit),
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
        let mut c = Checker { sigs: &sigs, scopes: vec![HashMap::new()], ret: f.ret };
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

struct Checker<'a> {
    sigs: &'a HashMap<&'a str, Signature>,
    /// name -> (type, mutable), innermost scope last
    scopes: Vec<HashMap<String, (Type, bool)>>,
    ret: Type,
}

impl Checker<'_> {
    fn lookup(&self, name: &str) -> Option<(Type, bool)> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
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
                Some((_, false)) => {
                    return Err(Error::new(
                        *line,
                        *column,
                        format!("`{name}` cannot change: declare it with `let mut`"),
                    ))
                }
                Some((ty, true)) => self.expect(value, ty)?,
            },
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
