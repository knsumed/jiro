//! x86-64 machine code for the few instructions stage 0 needs.
//! Values live in `rax`; `rcx` holds the right operand of binary operators.

pub type Label = usize;

#[derive(Default)]
pub struct Asm {
    pub code: Vec<u8>,
    labels: Vec<Option<usize>>,
    /// (position of a rel32 field, label it points to)
    fixups: Vec<(usize, Label)>,
}

/// Condition codes for `setcc`.
#[derive(Clone, Copy)]
pub enum Cond {
    Eq = 0x94,
    Ne = 0x95,
    Lt = 0x9C,
    Ge = 0x9D,
    Le = 0x9E,
    Gt = 0x9F,
}

impl Asm {
    fn emit(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    fn emit_i32(&mut self, v: i32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    pub fn new_label(&mut self) -> Label {
        self.labels.push(None);
        self.labels.len() - 1
    }

    pub fn bind(&mut self, l: Label) {
        self.labels[l] = Some(self.code.len());
    }

    fn rel32(&mut self, opcode: &[u8], l: Label) {
        self.emit(opcode);
        self.fixups.push((self.code.len(), l));
        self.emit_i32(0);
    }

    pub fn jmp(&mut self, l: Label) {
        self.rel32(&[0xE9], l);
    }
    pub fn je(&mut self, l: Label) {
        self.rel32(&[0x0F, 0x84], l);
    }
    pub fn jne(&mut self, l: Label) {
        self.rel32(&[0x0F, 0x85], l);
    }
    pub fn call(&mut self, l: Label) {
        self.rel32(&[0xE8], l);
    }
    /// Unsigned `>=`, after `cmp a, b`: jump if a >= b.
    pub fn jae(&mut self, l: Label) {
        self.rel32(&[0x0F, 0x83], l);
    }
    /// Unsigned `>`.
    pub fn ja(&mut self, l: Label) {
        self.rel32(&[0x0F, 0x87], l);
    }
    /// Jump if negative (sign flag).
    pub fn js(&mut self, l: Label) {
        self.rel32(&[0x0F, 0x88], l);
    }

    /// Raw bytes, for the fixed sequences of the built-ins.
    pub fn raw(&mut self, bytes: &[u8]) {
        self.emit(bytes);
    }

    /// `mov rcx, imm64`; returns where the immediate is (for relocation).
    pub fn mov_rcx_imm(&mut self, v: i64) -> usize {
        self.emit(&[0x48, 0xB9]);
        let at = self.code.len();
        self.code.extend_from_slice(&v.to_le_bytes());
        at
    }

    /// Resolves jumps and calls. Panics on an unbound label (a compiler bug).
    pub fn finish(mut self) -> Vec<u8> {
        for (at, l) in self.fixups.drain(..) {
            let target = self.labels[l].expect("unbound label");
            let rel = target as i64 - (at as i64 + 4);
            self.code[at..at + 4].copy_from_slice(&(rel as i32).to_le_bytes());
        }
        self.code
    }

    pub fn push_rax(&mut self) { self.emit(&[0x50]); }
    pub fn pop_rax(&mut self) { self.emit(&[0x58]); }
    pub fn mov_rcx_rax(&mut self) { self.emit(&[0x48, 0x89, 0xC1]); }

    pub fn prologue(&mut self, slots: i32) {
        self.emit(&[0x55, 0x48, 0x89, 0xE5]); // push rbp; mov rbp, rsp
        if slots > 0 {
            self.emit(&[0x48, 0x81, 0xEC]); // sub rsp, imm32
            self.emit_i32(slots * 8);
        }
    }
    pub fn epilogue(&mut self) {
        self.emit(&[0x48, 0x89, 0xEC, 0x5D, 0xC3]); // mov rsp, rbp; pop rbp; ret
    }
    pub fn add_rsp(&mut self, bytes: i32) {
        self.emit(&[0x48, 0x81, 0xC4]);
        self.emit_i32(bytes);
    }

    /// `mov rax, imm64`; returns where the immediate is (for relocation).
    pub fn mov_rax_imm(&mut self, v: i64) -> usize {
        self.emit(&[0x48, 0xB8]);
        let at = self.code.len();
        self.code.extend_from_slice(&v.to_le_bytes());
        at
    }
    pub fn load_local(&mut self, disp: i32) {
        self.emit(&[0x48, 0x8B, 0x85]); // mov rax, [rbp + disp32]
        self.emit_i32(disp);
    }
    pub fn store_local(&mut self, disp: i32) {
        self.emit(&[0x48, 0x89, 0x85]); // mov [rbp + disp32], rax
        self.emit_i32(disp);
    }

    pub fn add(&mut self) { self.emit(&[0x48, 0x01, 0xC8]); }
    pub fn sub(&mut self) { self.emit(&[0x48, 0x29, 0xC8]); }
    pub fn imul(&mut self) { self.emit(&[0x48, 0x0F, 0xAF, 0xC1]); }
    /// rax = rax / rcx (signed); the remainder goes to rdx.
    pub fn idiv(&mut self) { self.emit(&[0x48, 0x99, 0x48, 0xF7, 0xF9]); }
    pub fn mov_rax_rdx(&mut self) { self.emit(&[0x48, 0x89, 0xD0]); }
    pub fn neg(&mut self) { self.emit(&[0x48, 0xF7, 0xD8]); }
    pub fn not_bool(&mut self) { self.emit(&[0x48, 0x83, 0xF0, 0x01]); }
    pub fn test_rax(&mut self) { self.emit(&[0x48, 0x85, 0xC0]); }
    /// rax = (rax <cond> rcx) as 0 or 1.
    pub fn compare(&mut self, c: Cond) {
        self.emit(&[0x48, 0x39, 0xC8, 0x0F, c as u8, 0xC0, 0x48, 0x0F, 0xB6, 0xC0]);
    }

    pub fn mov_rdi_rax(&mut self) { self.emit(&[0x48, 0x89, 0xC7]); }
    /// For a text value in rax (address of [len: u64][bytes]): rsi = len, rdi = bytes.
    pub fn text_args(&mut self) { self.emit(&[0x48, 0x8B, 0x30, 0x48, 0x8D, 0x78, 0x08]); }
    /// System call into jinxed.
    pub fn syscall(&mut self) { self.emit(&[0xCD, 0x4A]); }
    pub fn ud2(&mut self) { self.emit(&[0x0F, 0x0B]); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        let mut a = Asm::default();
        a.mov_rax_imm(1);
        a.load_local(-8);
        a.compare(Cond::Lt);
        a.syscall();
        assert_eq!(
            a.finish(),
            vec![
                0x48, 0xB8, 1, 0, 0, 0, 0, 0, 0, 0, // mov rax, 1
                0x48, 0x8B, 0x85, 0xF8, 0xFF, 0xFF, 0xFF, // mov rax, [rbp-8]
                0x48, 0x39, 0xC8, 0x0F, 0x9C, 0xC0, 0x48, 0x0F, 0xB6, 0xC0, // cmp; setl; movzx
                0xCD, 0x4A, // int 0x4A
            ]
        );
    }

    #[test]
    fn jumps_resolve_both_ways() {
        let mut a = Asm::default();
        let top = a.new_label();
        let end = a.new_label();
        a.bind(top);
        a.je(end); // 6 bytes at 0
        a.jmp(top); // 5 bytes at 6
        a.bind(end); // 11
        let code = a.finish();
        assert_eq!(&code[2..6], &5i32.to_le_bytes()); // 11 - 6
        assert_eq!(&code[7..11], &(-11i32).to_le_bytes()); // 0 - 11
    }
}
