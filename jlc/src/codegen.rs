//! Program tree to a `.jx` program. Stack-based, no optimisation.
//!
//! Calling convention (inside a program): arguments are pushed left to right,
//! the caller removes them; the result is in rax. Locals live below rbp.
//! Text and bytes values are addresses of `[length: u64][bytes]` (texts in
//! the data part, bytes from `alloc`). Globals are 8-byte slots after the
//! image (the `.jx` zeroed part).

use std::collections::HashMap;

use crate::ast::*;
use crate::x86::{Asm, Cond, Label};

const SYS_PRINT: i64 = 1;
const SYS_EXIT: i64 = 2;
const SYS_PRINT_INT: i64 = 3;
const SYS_ALLOC: i64 = 4;
const SYS_FILE_SIZE: i64 = 5;
const SYS_READ_FILE: i64 = 6;
const SYS_WRITE_FILE: i64 = 7;
const SYS_ARGS: i64 = 8;
const SYS_YIELD: i64 = 9;
const SYS_SLEEP: i64 = 10;
const SYS_TIME: i64 = 11;
const SYS_SPAWN: i64 = 12;
const SYS_WAIT: i64 = 13;
const SYS_SOUND: i64 = 14;
const SYS_WINDOW: i64 = 15;
const SYS_DRAW: i64 = 16;
const SYS_EVENT: i64 = 17;
const SYS_CONNECT: i64 = 18;
const SYS_SEND: i64 = 19;
const SYS_RECEIVE: i64 = 20;
const SYS_CLOSE: i64 = 21;
const SYS_PING: i64 = 22;
const SYS_NET_STATUS: i64 = 23;
const SYS_CONNECT_TLS: i64 = 24;
/// Exit code of a program stopped by a bad index.
pub const OUT_OF_BOUNDS_EXIT: i64 = 101;

// Fixed sequences (see the M6 plan). rax = base, rcx = index, rdx = value.
const LOAD_LEN: [u8; 3] = [0x48, 0x8B, 0x00]; // mov rax, [rax]
const CMP_RCX_LEN: [u8; 3] = [0x48, 0x3B, 0x08]; // cmp rcx, [rax]
const LOAD_BYTE: [u8; 5] = [0x0F, 0xB6, 0x44, 0x08, 0x08]; // movzx eax, byte [rax+rcx+8]
const STORE_BYTE: [u8; 4] = [0x88, 0x54, 0x08, 0x08]; // mov [rax+rcx+8], dl
const MOV_RDX_RAX: [u8; 3] = [0x48, 0x89, 0xC2];
const MOV_RSI_RAX: [u8; 3] = [0x48, 0x89, 0xC6];
const POP_RCX: [u8; 1] = [0x59];
const POP_RSI: [u8; 1] = [0x5E];
const POP_RDI: [u8; 1] = [0x5F];
// get_int: rdx = len / 8; cmp rcx, rdx; then mov rax, [rax+rcx*8+8]
const SLOTS_RDX: [u8; 7] = [0x48, 0x8B, 0x10, 0x48, 0xC1, 0xEA, 0x03];
const CMP_RCX_RDX: [u8; 3] = [0x48, 0x39, 0xD1];
const LOAD_SLOT: [u8; 5] = [0x48, 0x8B, 0x44, 0xC8, 0x08];
// set_int: rsi = len / 8; cmp rcx, rsi; then mov [rax+rcx*8+8], rdx
const SLOTS_RSI: [u8; 7] = [0x48, 0x8B, 0x30, 0x48, 0xC1, 0xEE, 0x03];
const CMP_RCX_RSI: [u8; 3] = [0x48, 0x39, 0xF1];
const STORE_SLOT: [u8; 5] = [0x48, 0x89, 0x54, 0xC8, 0x08];
// print_bytes: test rcx; test rdx; rsi = rcx + rdx; cmp rsi, [rax];
// then rdi = rax + rcx + 8, rsi = rdx
const TEST_RCX: [u8; 3] = [0x48, 0x85, 0xC9];
const TEST_RDX: [u8; 3] = [0x48, 0x85, 0xD2];
const RSI_END: [u8; 6] = [0x48, 0x89, 0xCE, 0x48, 0x01, 0xD6];
const CMP_RSI_LEN: [u8; 3] = [0x48, 0x3B, 0x30];
const PART_ARGS: [u8; 8] = [0x48, 0x8D, 0x7C, 0x08, 0x08, 0x48, 0x89, 0xD6];
// globals: load mov rax, [rax]; store mov [rcx], rax
const STORE_GLOBAL: [u8; 3] = [0x48, 0x89, 0x01];

#[derive(Clone, Copy)]
enum Reloc {
    /// Offset of a text in the data part.
    Text(usize),
    /// Slot of a global, after the image.
    Global(usize),
}

pub fn generate(program: &Program) -> Vec<u8> {
    let mut g = Gen {
        asm: Asm::default(),
        data: Vec::new(),
        relocs: Vec::new(),
        fns: HashMap::new(),
        consts: program.consts.iter().map(|c| (c.name.clone(), c.value)).collect(),
        globals: program.globals.iter().enumerate().map(|(i, v)| (v.name.clone(), i)).collect(),
        out_of_bounds: 0,
    };
    for f in &program.functions {
        let l = g.asm.new_label();
        g.fns.insert(f.name.clone(), l);
    }
    g.out_of_bounds = g.asm.new_label();

    // Entry: call main, then exit(0).
    let main = g.fns["main"];
    g.asm.call(main);
    g.asm.mov_rax_imm(0);
    g.asm.mov_rdi_rax();
    g.asm.mov_rax_imm(SYS_EXIT);
    g.asm.syscall();
    g.asm.ud2();

    // Shared: a bad index prints a message and ends the program.
    g.asm.bind(g.out_of_bounds);
    g.load_text("index out of bounds\n");
    g.asm.text_args();
    g.asm.mov_rax_imm(SYS_PRINT);
    g.asm.syscall();
    g.asm.mov_rax_imm(OUT_OF_BOUNDS_EXIT);
    g.asm.mov_rdi_rax();
    g.asm.mov_rax_imm(SYS_EXIT);
    g.asm.syscall();
    g.asm.ud2();

    for f in &program.functions {
        g.function(f);
    }

    let mut image = g.asm.finish();
    // The code has pages of its own: they are run, the data's are written.
    image.resize(image.len().next_multiple_of(4096), 0xCC);
    let data_at = image.len() as u64;
    let globals_at = data_at + g.data.len() as u64;
    for (at, r) in &g.relocs {
        let addr = match r {
            Reloc::Text(off) => jx::BASE + data_at + *off as u64,
            Reloc::Global(i) => jx::BASE + globals_at + 8 * *i as u64,
        };
        image[*at..*at + 8].copy_from_slice(&addr.to_le_bytes());
    }
    image.extend_from_slice(&g.data);

    let zero_size = 8 * program.globals.len() as u32;
    let header = jx::Header { entry: 0, image_size: image.len() as u32, zero_size, stack_size: 0, code_size: data_at as u32 };
    let mut out = header.to_bytes().to_vec();
    out.extend_from_slice(&image);
    out
}

struct Gen {
    asm: Asm,
    data: Vec<u8>,
    /// (position of an imm64 in the code, what it points to)
    relocs: Vec<(usize, Reloc)>,
    fns: HashMap<String, Label>,
    consts: HashMap<String, i64>,
    globals: HashMap<String, usize>,
    out_of_bounds: Label,
}

/// Where names live in the current function: rbp-relative offsets.
struct Frame {
    scopes: Vec<HashMap<String, i32>>,
    next: i32,
}

impl Frame {
    fn lookup(&self, name: &str) -> Option<i32> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).copied()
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

    /// rax = the value of a name (a local, a global or a constant).
    fn load_name(&mut self, name: &str, frame: &Frame) {
        if let Some(disp) = frame.lookup(name) {
            self.asm.load_local(disp);
        } else if let Some(&i) = self.globals.get(name) {
            let at = self.asm.mov_rax_imm(0);
            self.relocs.push((at, Reloc::Global(i)));
            self.asm.raw(&LOAD_LEN);
        } else {
            self.asm.mov_rax_imm(self.consts[name]);
        }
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
                match frame.lookup(name) {
                    Some(disp) => self.asm.store_local(disp),
                    None => {
                        let at = self.asm.mov_rcx_imm(0);
                        self.relocs.push((at, Reloc::Global(self.globals[name])));
                        self.asm.raw(&STORE_GLOBAL);
                    }
                }
            }
            Stmt::IndexAssign { name, index, value, .. } => {
                self.load_name(name, frame);
                self.asm.push_rax();
                self.expr(index, frame);
                self.asm.push_rax();
                self.expr(value, frame);
                self.asm.raw(&MOV_RDX_RAX);
                self.asm.raw(&POP_RCX);
                self.asm.pop_rax();
                self.asm.raw(&CMP_RCX_LEN);
                self.asm.jae(self.out_of_bounds);
                self.asm.raw(&STORE_BYTE);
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

    /// rax = the address of a text in the data part.
    fn load_text(&mut self, s: &str) {
        let off = self.text(s);
        let at = self.asm.mov_rax_imm(0);
        self.relocs.push((at, Reloc::Text(off)));
    }

    /// Evaluates the arguments, pushing all but the last (left in rax).
    fn args(&mut self, args: &[Expr], frame: &mut Frame) {
        for (i, a) in args.iter().enumerate() {
            self.expr(a, frame);
            if i + 1 < args.len() {
                self.asm.push_rax();
            }
        }
    }

    fn sys(&mut self, number: i64) {
        self.asm.mov_rax_imm(number);
        self.asm.syscall();
    }

    fn builtin(&mut self, name: &str, args: &[Expr], frame: &mut Frame) -> bool {
        match name {
            "print" => {
                self.args(args, frame);
                self.asm.text_args();
                self.sys(SYS_PRINT);
            }
            "print_int" | "exit" | "alloc" | "file_size" | "sleep" | "wait" | "draw" | "close" | "ping" => {
                self.args(args, frame);
                self.asm.mov_rdi_rax();
                self.sys(match name {
                    "exit" => SYS_EXIT,
                    "draw" => SYS_DRAW,
                    "print_int" => SYS_PRINT_INT,
                    "alloc" => SYS_ALLOC,
                    "sleep" => SYS_SLEEP,
                    "wait" => SYS_WAIT,
                    "close" => SYS_CLOSE,
                    "ping" => SYS_PING,
                    _ => SYS_FILE_SIZE,
                });
            }
            "yield" => self.sys(SYS_YIELD),
            "event" => self.sys(SYS_EVENT),
            "net_status" => self.sys(SYS_NET_STATUS),
            "connect" | "connect_tls" | "receive" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RSI_RAX);
                self.asm.raw(&POP_RDI);
                self.sys(match name {
                    "connect" => SYS_CONNECT,
                    "connect_tls" => SYS_CONNECT_TLS,
                    _ => SYS_RECEIVE,
                });
            }
            "send" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RDX_RAX);
                self.asm.raw(&POP_RSI);
                self.asm.raw(&POP_RDI);
                self.sys(SYS_SEND);
            }
            "window" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RDX_RAX);
                self.asm.raw(&POP_RSI);
                self.asm.raw(&POP_RDI);
                self.sys(SYS_WINDOW);
            }
            "time" => self.sys(SYS_TIME),
            "spawn" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RSI_RAX);
                self.asm.raw(&POP_RDI);
                self.sys(SYS_SPAWN);
            }
            "sound" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RSI_RAX);
                self.asm.raw(&POP_RDI);
                self.sys(SYS_SOUND);
            }
            "len" => {
                self.args(args, frame);
                self.asm.raw(&LOAD_LEN);
            }
            "to_text" => self.args(args, frame),
            "args" => self.sys(SYS_ARGS),
            "read_file" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RSI_RAX);
                self.asm.raw(&POP_RDI);
                self.sys(SYS_READ_FILE);
            }
            "write_file" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RDX_RAX);
                self.asm.raw(&POP_RSI);
                self.asm.raw(&POP_RDI);
                self.sys(SYS_WRITE_FILE);
            }
            "get_int" => {
                self.args(args, frame);
                self.asm.mov_rcx_rax();
                self.asm.pop_rax();
                self.asm.raw(&SLOTS_RDX);
                self.asm.raw(&CMP_RCX_RDX);
                self.asm.jae(self.out_of_bounds);
                self.asm.raw(&LOAD_SLOT);
            }
            "set_int" | "print_bytes" => {
                self.args(args, frame);
                self.asm.raw(&MOV_RDX_RAX);
                self.asm.raw(&POP_RCX);
                self.asm.pop_rax();
                if name == "set_int" {
                    self.asm.raw(&SLOTS_RSI);
                    self.asm.raw(&CMP_RCX_RSI);
                    self.asm.jae(self.out_of_bounds);
                    self.asm.raw(&STORE_SLOT);
                } else {
                    self.asm.raw(&TEST_RCX);
                    self.asm.js(self.out_of_bounds);
                    self.asm.raw(&TEST_RDX);
                    self.asm.js(self.out_of_bounds);
                    self.asm.raw(&RSI_END);
                    self.asm.raw(&CMP_RSI_LEN);
                    self.asm.ja(self.out_of_bounds);
                    self.asm.raw(&PART_ARGS);
                    self.sys(SYS_PRINT);
                }
            }
            _ => return false,
        }
        true
    }

    fn expr(&mut self, e: &Expr, frame: &mut Frame) {
        match &e.kind {
            ExprKind::Int(n) => {
                self.asm.mov_rax_imm(*n);
            }
            ExprKind::Bool(b) => {
                self.asm.mov_rax_imm(*b as i64);
            }
            ExprKind::Str(s) => self.load_text(s),
            ExprKind::Name(n) => self.load_name(n, frame),
            ExprKind::Index(x, i) => {
                self.expr(x, frame);
                self.asm.push_rax();
                self.expr(i, frame);
                self.asm.mov_rcx_rax();
                self.asm.pop_rax();
                self.asm.raw(&CMP_RCX_LEN);
                self.asm.jae(self.out_of_bounds);
                self.asm.raw(&LOAD_BYTE);
            }
            ExprKind::Call(name, args) => {
                if !self.builtin(name, args, frame) {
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
            }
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
        let mut text = 13u64.to_le_bytes().to_vec();
        text.extend_from_slice(b"Hello arcane\n");
        let at = image.windows(text.len()).position(|w| w == text).expect("text in data");
        assert_eq!(at % 8, 0);
        assert!(h.code_size > 0 && at >= h.code_size as usize, "no text among the code");
        // The code loads the text's absolute address.
        let addr = (jx::BASE + at as u64).to_le_bytes();
        assert!(image.windows(8).any(|w| w == addr));
    }

    #[test]
    fn globals_live_after_the_image() {
        let jx = compile("var a: int; var b: int; fn main() { b = 7; }").unwrap();
        let h = jx::parse(&jx).unwrap();
        assert_eq!(h.zero_size, 16);
        // `mov rcx, <address of b>; mov [rcx], rax`
        let addr = (jx::BASE + h.image_size as u64 + 8).to_le_bytes();
        let mut store = vec![0x48, 0xB9];
        store.extend_from_slice(&addr);
        store.extend_from_slice(&[0x48, 0x89, 0x01]);
        assert!(jx.windows(store.len()).any(|w| w == store));
    }

    #[test]
    fn index_is_checked() {
        let jx = compile("fn main() { let t: text = \"ab\"; print_int(t[1]); }").unwrap();
        // cmp rcx, [rax]; jae <out of bounds>; movzx eax, byte [rax+rcx+8]
        let at = jx.windows(5).position(|w| w == [0x48, 0x3B, 0x08, 0x0F, 0x83]).expect("bounds check");
        assert_eq!(&jx[at + 9..at + 14], &[0x0F, 0xB6, 0x44, 0x08, 0x08]);
    }

    #[test]
    fn all_samples_compile() {
        for src in [
            include_str!("../../programs/hello.jl"),
            include_str!("../../programs/count.jl"),
            include_str!("../../programs/crash.jl"),
            include_str!("../../programs/bounds.jl"),
            include_str!("../../programs/same.jl"),
            include_str!("../../programs/clock.jl"),
            include_str!("../../programs/spin.jl"),
            include_str!("../../programs/pair.jl"),
            include_str!("../../programs/beep.jl"),
            include_str!("../../programs/tune.jl"),
            include_str!("../../programs/play.jl"),
            include_str!("../../programs/scribble.jl"),
            include_str!("../../tests/hostile/bomb.jl"),
        ] {
            jx::parse(&compile(src).unwrap()).unwrap();
        }
    }
}
