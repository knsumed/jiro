//! Program tree to a `.jx` program. Stack-based, no optimisation.
//!
//! Calling convention (inside a program): arguments are pushed left to right,
//! the caller removes them; the result is in rax. Locals live below rbp.
//! Text values are addresses of `[length: u64][bytes]` in the data part.

use std::collections::HashMap;

use crate::ast::*;
use crate::x86::{Asm, Cond, Label};

const SYS_PRINT: i64 = 1;
const SYS_EXIT: i64 = 2;
const SYS_PRINT_INT: i64 = 3;

pub fn generate(program: &Program) -> Vec<u8> {
    let mut g = Gen { asm: Asm::default(), data: Vec::new(), relocs: Vec::new(), fns: HashMap::new() };
    for f in &program.functions {
        let l = g.asm.new_label();
        g.fns.insert(f.name.clone(), l);
    }

    // Entry: call main, then exit(0).
    let main = g.fns["main"];
    g.asm.call(main);
    g.asm.mov_rax_imm(0);
    g.asm.mov_rdi_rax();
    g.asm.mov_rax_imm(SYS_EXIT);
    g.asm.syscall();
    g.asm.ud2();

    for f in &program.functions {
        g.function(f);
    }

    let mut image = g.asm.finish();
    while image.len() % 8 != 0 {
        image.push(0xCC);
    }
    let data_at = image.len() as u64;
    for (at, off) in &g.relocs {
        let addr = jx::BASE + data_at + *off as u64;
        image[*at..*at + 8].copy_from_slice(&addr.to_le_bytes());
    }
    image.extend_from_slice(&g.data);

    let header = jx::Header { entry: 0, image_size: image.len() as u32, zero_size: 0, stack_size: 0 };
    let mut out = header.to_bytes().to_vec();
    out.extend_from_slice(&image);
    out
}

struct Gen {
    asm: Asm,
    data: Vec<u8>,
    /// (position of an imm64 in the code, offset of a text in `data`)
    relocs: Vec<(usize, usize)>,
    fns: HashMap<String, Label>,
}

/// Where names live in the current function: rbp-relative offsets.
struct Frame {
    scopes: Vec<HashMap<String, i32>>,
    next: i32,
}

impl Frame {
    fn lookup(&self, name: &str) -> i32 {
        *self.scopes.iter().rev().find_map(|s| s.get(name)).expect("checked name")
    }
}

fn count_lets(body: &[Stmt]) -> i32 {
    body.iter()
        .map(|s| match s {
            Stmt::Let { .. } => 1,
            Stmt::If { then, otherwise, .. } => count_lets(then) + otherwise.as_deref().map_or(0, count_lets),
            Stmt::While { body, .. } => count_lets(body),
            _ => 0,
        })
        .sum()
}

impl Gen {
    fn function(&mut self, f: &Function) {
        let l = self.fns[&f.name];
        self.asm.bind(l);
        self.asm.prologue(count_lets(&f.body));
        let n = f.params.len() as i32;
        let params = f.params.iter().enumerate().map(|(i, (name, _))| (name.clone(), 16 + 8 * (n - 1 - i as i32)));
        let mut frame = Frame { scopes: vec![params.collect()], next: 0 };
        self.block(&f.body, &mut frame);
        self.asm.epilogue();
    }

    fn block(&mut self, stmts: &[Stmt], frame: &mut Frame) {
        frame.scopes.push(HashMap::new());
        for s in stmts {
            self.stmt(s, frame);
        }
        frame.scopes.pop();
    }

    fn stmt(&mut self, s: &Stmt, frame: &mut Frame) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.expr(value, frame);
                frame.next += 1;
                let disp = -8 * frame.next;
                self.asm.store_local(disp);
                frame.scopes.last_mut().unwrap().insert(name.clone(), disp);
            }
            Stmt::Assign { name, value, .. } => {
                self.expr(value, frame);
                let disp = frame.lookup(name);
                self.asm.store_local(disp);
            }
            Stmt::If { cond, then, otherwise } => {
                let (else_l, end) = (self.asm.new_label(), self.asm.new_label());
                self.expr(cond, frame);
                self.asm.test_rax();
                self.asm.je(else_l);
                self.block(then, frame);
                self.asm.jmp(end);
                self.asm.bind(else_l);
                if let Some(e) = otherwise {
                    self.block(e, frame);
                }
                self.asm.bind(end);
            }
            Stmt::While { cond, body } => {
                let (top, end) = (self.asm.new_label(), self.asm.new_label());
                self.asm.bind(top);
                self.expr(cond, frame);
                self.asm.test_rax();
                self.asm.je(end);
                self.block(body, frame);
                self.asm.jmp(top);
                self.asm.bind(end);
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v, frame);
                }
                self.asm.epilogue();
            }
            Stmt::Expr(e) => self.expr(e, frame),
        }
    }

    fn text(&mut self, s: &str) -> usize {
        let off = self.data.len();
        self.data.extend_from_slice(&(s.len() as u64).to_le_bytes());
        self.data.extend_from_slice(s.as_bytes());
        while self.data.len() % 8 != 0 {
            self.data.push(0);
        }
        off
    }

    fn expr(&mut self, e: &Expr, frame: &mut Frame) {
        match &e.kind {
            ExprKind::Int(n) => {
                self.asm.mov_rax_imm(*n);
            }
            ExprKind::Bool(b) => {
                self.asm.mov_rax_imm(*b as i64);
            }
            ExprKind::Str(s) => {
                let off = self.text(s);
                let at = self.asm.mov_rax_imm(0);
                self.relocs.push((at, off));
            }
            ExprKind::Name(n) => self.asm.load_local(frame.lookup(n)),
            ExprKind::Call(name, args) => match name.as_str() {
                "print" => {
                    self.expr(&args[0], frame);
                    self.asm.text_args();
                    self.asm.mov_rax_imm(SYS_PRINT);
                    self.asm.syscall();
                }
                "print_int" | "exit" => {
                    self.expr(&args[0], frame);
                    self.asm.mov_rdi_rax();
                    self.asm.mov_rax_imm(if name == "exit" { SYS_EXIT } else { SYS_PRINT_INT });
                    self.asm.syscall();
                }
                _ => {
                    for a in args {
                        self.expr(a, frame);
                        self.asm.push_rax();
                    }
                    let l = self.fns[name];
                    self.asm.call(l);
                    if !args.is_empty() {
                        self.asm.add_rsp(8 * args.len() as i32);
                    }
                }
            },
            ExprKind::Unary(UnOp::Neg, x) => {
                self.expr(x, frame);
                self.asm.neg();
            }
            ExprKind::Unary(UnOp::Not, x) => {
                self.expr(x, frame);
                self.asm.not_bool();
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                // Short-circuit: rax already holds the answer when we skip `r`.
                let end = self.asm.new_label();
                self.expr(l, frame);
                self.asm.test_rax();
                if *op == BinOp::And { self.asm.je(end) } else { self.asm.jne(end) }
                self.expr(r, frame);
                self.asm.bind(end);
            }
            ExprKind::Binary(op, l, r) => {
                self.expr(l, frame);
                self.asm.push_rax();
                self.expr(r, frame);
                self.asm.mov_rcx_rax();
                self.asm.pop_rax();
                match op {
                    BinOp::Add => self.asm.add(),
                    BinOp::Sub => self.asm.sub(),
                    BinOp::Mul => self.asm.imul(),
                    BinOp::Div => self.asm.idiv(),
                    BinOp::Rem => {
                        self.asm.idiv();
                        self.asm.mov_rax_rdx();
                    }
                    BinOp::Lt => self.asm.compare(Cond::Lt),
                    BinOp::Le => self.asm.compare(Cond::Le),
                    BinOp::Gt => self.asm.compare(Cond::Gt),
                    BinOp::Ge => self.asm.compare(Cond::Ge),
                    BinOp::Eq => self.asm.compare(Cond::Eq),
                    BinOp::Ne => self.asm.compare(Cond::Ne),
                    BinOp::And | BinOp::Or => unreachable!(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::compile;

    #[test]
    fn hello_layout() {
        let jx = compile(include_str!("../../programs/hello.jl")).unwrap();
        let h = jx::parse(&jx).unwrap();
        assert_eq!(h.entry, 0);
        let image = &jx[jx::HEADER_SIZE..];
        assert_eq!(image.len(), h.image_size as usize);
        assert_eq!(image[0], 0xE8, "entry starts with `call main`");
        let mut text = 11u64.to_le_bytes().to_vec();
        text.extend_from_slice(b"Hello jiro\n");
        let at = image.windows(text.len()).position(|w| w == text).expect("text in data");
        assert_eq!(at % 8, 0);
        // The code loads the text's absolute address.
        let addr = (jx::BASE + at as u64).to_le_bytes();
        assert!(image.windows(8).any(|w| w == addr));
    }

    #[test]
    fn all_samples_compile() {
        for src in [
            include_str!("../../programs/hello.jl"),
            include_str!("../../programs/count.jl"),
            include_str!("../../programs/crash.jl"),
        ] {
            jx::parse(&compile(src).unwrap()).unwrap();
        }
    }
}
