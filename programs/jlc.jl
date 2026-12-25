// jlc - the jinx-lang compiler, stage 1, written in jinx-lang.
//
//   jlc <input.jl> <output.jx>
//
// It makes exactly the same program, byte for byte, as stage 0 (jlc/ in
// Rust), so that it can compile itself: stage 0 builds it once, then it
// rebuilds itself and the result is the same.
//
// How it works: the source is cut into a token table. Pass 1 reads the top
// level (constants, globals, function signatures). Pass 2 reads each function
// body once, checking types and writing x86-64 code as it goes. Stack-based
// code, no optimisation: values live in rax, the right operand of an
// operator in rcx. All jumps are rel32 and are patched at the end.

// ---- token kinds ----
const T_EOF: int = 0;
const T_IDENT: int = 1;
const T_INT: int = 2;
const T_STR: int = 3;
const T_FN: int = 4;
const T_CONST: int = 5;
const T_VAR: int = 6;
const T_LET: int = 7;
const T_MUT: int = 8;
const T_IF: int = 9;
const T_ELSE: int = 10;
const T_WHILE: int = 11;
const T_RETURN: int = 12;
const T_TRUE: int = 13;
const T_FALSE: int = 14;
const T_LPAREN: int = 15;
const T_RPAREN: int = 16;
const T_LBRACE: int = 17;
const T_RBRACE: int = 18;
const T_LBRACKET: int = 19;
const T_RBRACKET: int = 20;
const T_COMMA: int = 21;
const T_COLON: int = 22;
const T_SEMI: int = 23;
const T_ARROW: int = 24;
const T_PLUS: int = 25;
const T_MINUS: int = 26;
const T_STAR: int = 27;
const T_SLASH: int = 28;
const T_PERCENT: int = 29;
const T_BANG: int = 30;
const T_ASSIGN: int = 31;
const T_EQEQ: int = 32;
const T_NE: int = 33;
const T_LT: int = 34;
const T_LE: int = 35;
const T_GT: int = 36;
const T_GE: int = 37;
const T_ANDAND: int = 38;
const T_OROR: int = 39;

// A token is 6 slots: kind, start, length, value, line, column.
const TOK_SIZE: int = 6;

// ---- types ----
const TY_INT: int = 1;
const TY_BOOL: int = 2;
const TY_TEXT: int = 3;
const TY_BYTES: int = 4;
const TY_UNIT: int = 5;

// ---- limits ----
const CODE_MAX: int = 1048576;
const DATA_MAX: int = 262144;
const MAX_LABELS: int = 131072;
const MAX_FIXUPS: int = 131072;
const MAX_RELOCS: int = 65536;
const MAX_FNS: int = 1024;
const MAX_NAMES: int = 1024;
const MAX_LOCALS: int = 4096;
const MAX_PARAMS: int = 16;
// A function is FN_SIZE slots: header token, name token, parameter count,
// return type, body start token, body end token, then parameter types.
const FN_SIZE: int = 22;

const BASE: int = 1073741824;
const SYS_PRINT: int = 1;
const SYS_EXIT: int = 2;
const OUT_OF_BOUNDS_EXIT: int = 101;

var path: text;
var src: bytes;
var toks: bytes;
var ntok: int;
var pos: int;

var code: bytes;
var code_len: int;
var data: bytes;
var data_len: int;
var labels: bytes;
var nlabels: int;
var fixups: bytes;
var nfixups: int;
var relocs: bytes;
var nrelocs: int;

var fns: bytes;
var nfns: int;
var consts: bytes;
var nconsts: int;
var globals: bytes;
var nglobals: int;
var locals: bytes;
var nlocals: int;
var frame_next: int;
var ret_type: int;
var oob: int;
// Token where the last expression "is", as stage 0 reports errors.
var last_pos: int;

// ==== small helpers ====

fn tok(t: int, field: int) -> int {
    return get_int(toks, t * TOK_SIZE + field);
}

fn kind(t: int) -> int {
    return tok(t, 0);
}

fn peek() -> int {
    return kind(pos);
}

fn bump() {
    if kind(pos) != T_EOF {
        pos = pos + 1;
    }
}

fn is_alpha(c: int) -> bool {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '_';
}

fn is_digit(c: int) -> bool {
    return c >= '0' && c <= '9';
}

// The source bytes of token `t` equal `word`.
fn tok_is(t: int, word: text) -> bool {
    let start: int = tok(t, 1);
    let n: int = tok(t, 2);
    if n != len(word) {
        return false;
    }
    let mut i: int = 0;
    let mut same: bool = true;
    while same && i < n {
        same = src[start + i] == word[i];
        i = i + 1;
    }
    return same;
}

// Tokens `a` and `b` are the same name.
fn same_name(a: int, b: int) -> bool {
    let n: int = tok(a, 2);
    if n != tok(b, 2) {
        return false;
    }
    let sa: int = tok(a, 1);
    let sb: int = tok(b, 1);
    let mut i: int = 0;
    let mut same: bool = true;
    while same && i < n {
        same = src[sa + i] == src[sb + i];
        i = i + 1;
    }
    return same;
}

// Writes `v` as `n` little-endian bytes (two's complement) at `at`.
fn put(buf: bytes, at: int, v: int, n: int) {
    let mut i: int = 0;
    if v >= 0 {
        let mut w: int = v;
        while i < n {
            buf[at + i] = w % 256;
            w = w / 256;
            i = i + 1;
        }
    } else {
        let mut w: int = -v - 1;
        while i < n {
            buf[at + i] = 255 - w % 256;
            w = w / 256;
            i = i + 1;
        }
    }
}

// The n-th word (from 0) of a text, as a new text; empty if there is none.
fn word(t: text, n: int) -> text {
    let mut i: int = 0;
    let mut k: int = 0;
    while i < len(t) {
        while i < len(t) && t[i] == ' ' {
            i = i + 1;
        }
        let start: int = i;
        while i < len(t) && t[i] != ' ' {
            i = i + 1;
        }
        if k == n && i > start {
            let w: bytes = alloc(i - start);
            let mut j: int = 0;
            while j < i - start {
                w[j] = t[start + j];
                j = j + 1;
            }
            return to_text(w);
        }
        k = k + 1;
    }
    return "";
}

// ==== errors: "file:line:column: message", then exit code 1 ====

fn err_pos(line: int, column: int) {
    print(path);
    print(":");
    print_int(line);
    print(":");
    print_int(column);
    print(": ");
}

fn err_at(t: int) {
    err_pos(tok(t, 4), tok(t, 5));
}

fn err_end() {
    print("\n");
    exit(1);
}

fn fail(t: int, message: text) {
    err_at(t);
    print(message);
    err_end();
}

fn print_tok(t: int) {
    print_bytes(src, tok(t, 1), tok(t, 2));
}

// "<before><name><after>" at token `t`.
fn fail_name(t: int, before: text, name: int, after: text) {
    err_at(t);
    print(before);
    print_tok(name);
    print(after);
    err_end();
}

fn ty_name(ty: int) -> text {
    if ty == TY_INT {
        return "int";
    }
    if ty == TY_BOOL {
        return "bool";
    }
    if ty == TY_TEXT {
        return "text";
    }
    if ty == TY_BYTES {
        return "bytes";
    }
    return "()";
}

fn symbol(k: int) -> text {
    if k == T_FN { return "fn"; }
    if k == T_CONST { return "const"; }
    if k == T_VAR { return "var"; }
    if k == T_LET { return "let"; }
    if k == T_MUT { return "mut"; }
    if k == T_IF { return "if"; }
    if k == T_ELSE { return "else"; }
    if k == T_WHILE { return "while"; }
    if k == T_RETURN { return "return"; }
    if k == T_TRUE { return "true"; }
    if k == T_FALSE { return "false"; }
    if k == T_LPAREN { return "("; }
    if k == T_RPAREN { return ")"; }
    if k == T_LBRACE { return "{"; }
    if k == T_RBRACE { return "}"; }
    if k == T_LBRACKET { return "["; }
    if k == T_RBRACKET { return "]"; }
    if k == T_COMMA { return ","; }
    if k == T_COLON { return ":"; }
    if k == T_SEMI { return ";"; }
    if k == T_ARROW { return "->"; }
    if k == T_PLUS { return "+"; }
    if k == T_MINUS { return "-"; }
    if k == T_STAR { return "*"; }
    if k == T_SLASH { return "/"; }
    if k == T_PERCENT { return "%"; }
    if k == T_BANG { return "!"; }
    if k == T_ASSIGN { return "="; }
    if k == T_EQEQ { return "=="; }
    if k == T_NE { return "!="; }
    if k == T_LT { return "<"; }
    if k == T_LE { return "<="; }
    if k == T_GT { return ">"; }
    if k == T_GE { return ">="; }
    if k == T_ANDAND { return "&&"; }
    if k == T_OROR { return "||"; }
    return "?";
}

// "expected <what>, found <the current token>"
fn fail_expected(what: text) {
    err_at(pos);
    print("expected ");
    print(what);
    print(", found ");
    let k: int = peek();
    if k == T_EOF {
        print("end of file");
    } else if k == T_IDENT {
        print("`");
        print_tok(pos);
        print("`");
    } else if k == T_INT {
        print("`");
        print_int(tok(pos, 3));
        print("`");
    } else if k == T_STR {
        print("a string");
    } else {
        print("`");
        print(symbol(k));
        print("`");
    }
    err_end();
}

fn expect(k: int) {
    if peek() != k {
        let what: bytes = alloc(len(symbol(k)) + 2);
        what[0] = '`';
        let mut i: int = 0;
        while i < len(symbol(k)) {
            what[i + 1] = symbol(k)[i];
            i = i + 1;
        }
        what[len(what) - 1] = '`';
        fail_expected(to_text(what));
    }
    bump();
}

fn check_type(t: int, want: int, got: int) {
    if want != got {
        err_at(t);
        print("expected ");
        print(ty_name(want));
        print(", found ");
        print(ty_name(got));
        err_end();
    }
}

fn too_big() {
    print(path);
    print(": program too big\n");
    exit(1);
}

// ==== lexer ====

fn add_tok(k: int, start: int, n: int, value: int, line: int, column: int) {
    let b: int = ntok * TOK_SIZE;
    set_int(toks, b, k);
    set_int(toks, b + 1, start);
    set_int(toks, b + 2, n);
    set_int(toks, b + 3, value);
    set_int(toks, b + 4, line);
    set_int(toks, b + 5, column);
    ntok = ntok + 1;
}

fn lex_fail(line: int, column: int, message: text) {
    err_pos(line, column);
    print(message);
    err_end();
}

// The character an escape letter stands for, or -1.
fn escape(c: int) -> int {
    if c == 'n' { return '\n'; }
    if c == 't' { return '\t'; }
    if c == '0' { return 0; }
    if c == '\\' { return '\\'; }
    if c == '"' { return '"'; }
    if c == '\'' { return '\''; }
    return -1;
}

// Columns count characters: a UTF-8 continuation byte adds nothing.
fn step(c: int) -> int {
    if c >= 128 && c < 192 {
        return 0;
    }
    return 1;
}

// Bytes in the UTF-8 character starting with `c`, at most `left`.
fn utf8_len(c: int, left: int) -> int {
    let mut k: int = 1;
    if c >= 240 {
        k = 4;
    } else if c >= 224 {
        k = 3;
    } else if c >= 192 {
        k = 2;
    }
    if k > left {
        return left;
    }
    return k;
}

fn src_is(start: int, n: int, w: text) -> bool {
    if n != len(w) {
        return false;
    }
    let mut i: int = 0;
    let mut same: bool = true;
    while same && i < n {
        same = src[start + i] == w[i];
        i = i + 1;
    }
    return same;
}

fn keyword(start: int, n: int) -> int {
    if src_is(start, n, "fn") { return T_FN; }
    if src_is(start, n, "const") { return T_CONST; }
    if src_is(start, n, "var") { return T_VAR; }
    if src_is(start, n, "let") { return T_LET; }
    if src_is(start, n, "mut") { return T_MUT; }
    if src_is(start, n, "if") { return T_IF; }
    if src_is(start, n, "else") { return T_ELSE; }
    if src_is(start, n, "while") { return T_WHILE; }
    if src_is(start, n, "return") { return T_RETURN; }
    if src_is(start, n, "true") { return T_TRUE; }
    if src_is(start, n, "false") { return T_FALSE; }
    return T_IDENT;
}

fn single(c: int) -> int {
    if c == '(' { return T_LPAREN; }
    if c == ')' { return T_RPAREN; }
    if c == '{' { return T_LBRACE; }
    if c == '}' { return T_RBRACE; }
    if c == '[' { return T_LBRACKET; }
    if c == ']' { return T_RBRACKET; }
    if c == ',' { return T_COMMA; }
    if c == ':' { return T_COLON; }
    if c == ';' { return T_SEMI; }
    if c == '+' { return T_PLUS; }
    if c == '-' { return T_MINUS; }
    if c == '*' { return T_STAR; }
    if c == '/' { return T_SLASH; }
    if c == '%' { return T_PERCENT; }
    if c == '!' { return T_BANG; }
    if c == '=' { return T_ASSIGN; }
    if c == '<' { return T_LT; }
    if c == '>' { return T_GT; }
    return -1;
}

fn double(c: int, next: int) -> int {
    if c == '-' && next == '>' { return T_ARROW; }
    if c == '=' && next == '=' { return T_EQEQ; }
    if c == '!' && next == '=' { return T_NE; }
    if c == '<' && next == '=' { return T_LE; }
    if c == '>' && next == '=' { return T_GE; }
    if c == '&' && next == '&' { return T_ANDAND; }
    if c == '|' && next == '|' { return T_OROR; }
    return -1;
}

fn lex() {
    let n: int = len(src);
    toks = alloc((n + 2) * TOK_SIZE * 8);
    let mut i: int = 0;
    let mut line: int = 1;
    let mut col: int = 1;
    while i < n {
        let c: int = src[i];
        let mut next: int = -1;
        if i + 1 < n {
            next = src[i + 1];
        }
        if c == '\n' {
            i = i + 1;
            line = line + 1;
            col = 1;
        } else if c == ' ' || (c >= 9 && c <= 13) {
            i = i + 1;
            col = col + 1;
        } else if c == '/' && next == '/' {
            while i < n && src[i] != '\n' {
                col = col + step(src[i]);
                i = i + 1;
            }
        } else if is_alpha(c) {
            let start: int = i;
            let sc: int = col;
            while i < n && (is_alpha(src[i]) || is_digit(src[i])) {
                i = i + 1;
                col = col + 1;
            }
            add_tok(keyword(start, i - start), start, i - start, 0, line, sc);
        } else if is_digit(c) {
            let start: int = i;
            let sc: int = col;
            while i < n && is_digit(src[i]) {
                i = i + 1;
                col = col + 1;
            }
            let mut value: int = 0;
            let mut j: int = start;
            while j < i {
                let d: int = src[j] - '0';
                if value > (9223372036854775807 - d) / 10 {
                    err_pos(line, sc);
                    print("number too large: ");
                    print_bytes(src, start, i - start);
                    err_end();
                }
                value = value * 10 + d;
                j = j + 1;
            }
            add_tok(T_INT, start, i - start, value, line, sc);
        } else if c == '\'' {
            let mut value: int = 0;
            let mut clen: int = 0;
            if next == '\\' && i + 2 < n {
                value = escape(src[i + 2]);
                if value < 0 {
                    lex_fail(line, col + 1, "unknown escape in char");
                }
                clen = 2;
            } else if next >= 0 && next != '\'' && next != '\n' && next < 128 {
                value = next;
                clen = 1;
            } else {
                lex_fail(line, col, "bad char literal");
            }
            if !(i + 1 + clen < n && src[i + 1 + clen] == '\'') {
                lex_fail(line, col, "bad char literal");
            }
            add_tok(T_INT, i, clen + 2, value, line, col);
            i = i + clen + 2;
            col = col + clen + 2;
        } else if c == '"' {
            let start: int = i;
            let sc: int = col;
            i = i + 1;
            col = col + 1;
            let mut done: bool = false;
            while !done {
                if i >= n || src[i] == '\n' {
                    lex_fail(line, sc, "unterminated string");
                }
                let ch: int = src[i];
                if ch == '"' {
                    i = i + 1;
                    col = col + 1;
                    done = true;
                } else if ch == '\\' {
                    if i + 1 >= n || escape(src[i + 1]) < 0 {
                        lex_fail(line, col, "unknown escape in string");
                    }
                    i = i + 2;
                    col = col + 2;
                } else {
                    col = col + step(ch);
                    i = i + 1;
                }
            }
            add_tok(T_STR, start, i - start, 0, line, sc);
        } else {
            let mut k: int = double(c, next);
            let mut w: int = 2;
            if k < 0 {
                k = single(c);
                w = 1;
            }
            if k < 0 {
                err_pos(line, col);
                print("unexpected character '");
                print_bytes(src, i, utf8_len(c, n - i));
                print("'");
                err_end();
            }
            add_tok(k, i, w, 0, line, col);
            i = i + w;
            col = col + w;
        }
    }
    add_tok(T_EOF, i, 0, 0, line, col);
}

// ==== machine code ====

fn e(b: int) {
    if code_len >= CODE_MAX {
        too_big();
    }
    code[code_len] = b;
    code_len = code_len + 1;
}

fn hex_digit(c: int) -> int {
    if c >= '0' && c <= '9' {
        return c - '0';
    }
    return c - 'A' + 10;
}

// Emits bytes written as hex pairs: "48 89 C1".
fn ex(h: text) {
    let mut i: int = 0;
    while i + 1 < len(h) {
        e(hex_digit(h[i]) * 16 + hex_digit(h[i + 1]));
        i = i + 3;
    }
}

fn e32(v: int) {
    if code_len + 4 > CODE_MAX {
        too_big();
    }
    put(code, code_len, v, 4);
    code_len = code_len + 4;
}

fn e64(v: int) {
    if code_len + 8 > CODE_MAX {
        too_big();
    }
    put(code, code_len, v, 8);
    code_len = code_len + 8;
}

fn new_label() -> int {
    if nlabels >= MAX_LABELS {
        too_big();
    }
    set_int(labels, nlabels, -1);
    nlabels = nlabels + 1;
    return nlabels - 1;
}

fn bind(l: int) {
    set_int(labels, l, code_len);
}

// A jump or call to label `l`: opcode bytes, then a rel32 patched later.
fn rel32(opcode: text, l: int) {
    ex(opcode);
    if nfixups >= MAX_FIXUPS {
        too_big();
    }
    set_int(fixups, 2 * nfixups, code_len);
    set_int(fixups, 2 * nfixups + 1, l);
    nfixups = nfixups + 1;
    e32(0);
}

fn add_reloc(at: int, k: int, value: int) {
    if nrelocs >= MAX_RELOCS {
        too_big();
    }
    set_int(relocs, 3 * nrelocs, at);
    set_int(relocs, 3 * nrelocs + 1, k);
    set_int(relocs, 3 * nrelocs + 2, value);
    nrelocs = nrelocs + 1;
}

// mov rax, imm64; returns where the immediate is.
fn mov_rax_imm(v: int) -> int {
    ex("48 B8");
    let at: int = code_len;
    e64(v);
    return at;
}

fn mov_rcx_imm(v: int) -> int {
    ex("48 B9");
    let at: int = code_len;
    e64(v);
    return at;
}

fn load_local(disp: int) {
    ex("48 8B 85");
    e32(disp);
}

fn store_local(disp: int) {
    ex("48 89 85");
    e32(disp);
}

fn prologue(slots: int) {
    ex("55 48 89 E5");
    if slots > 0 {
        ex("48 81 EC");
        e32(slots * 8);
    }
}

fn epilogue() {
    ex("48 89 EC 5D C3");
}

fn sys(number: int) {
    mov_rax_imm(number);
    ex("CD 4A");
}

// ==== data: texts ====

fn data_room(n: int) {
    if data_len + n > DATA_MAX {
        too_big();
    }
}

// Ends a text started at `off` with `n` bytes: its length, then padding.
fn text_done(off: int, n: int) {
    put(data, off, n, 8);
    while data_len % 8 != 0 {
        data_len = data_len + 1;
    }
}

// A text given in this compiler (for its own messages).
fn text_of(s: text) -> int {
    let off: int = data_len;
    data_room(len(s) + 16);
    data_len = data_len + 8;
    let mut i: int = 0;
    while i < len(s) {
        data[data_len] = s[i];
        data_len = data_len + 1;
        i = i + 1;
    }
    text_done(off, len(s));
    return off;
}

// A string token, with its escapes.
fn text_of_tok(t: int) -> int {
    let off: int = data_len;
    data_room(tok(t, 2) + 16);
    data_len = data_len + 8;
    let mut i: int = tok(t, 1) + 1;
    let end: int = tok(t, 1) + tok(t, 2) - 1;
    while i < end {
        if src[i] == '\\' {
            data[data_len] = escape(src[i + 1]);
            i = i + 2;
        } else {
            data[data_len] = src[i];
            i = i + 1;
        }
        data_len = data_len + 1;
    }
    text_done(off, data_len - off - 8);
    return off;
}

fn load_text(off: int) {
    let at: int = mov_rax_imm(0);
    add_reloc(at, 0, off);
}

// ==== names ====

fn find_fn(name: int) -> int {
    let mut i: int = 0;
    while i < nfns {
        if same_name(get_int(fns, i * FN_SIZE + 1), name) {
            return i;
        }
        i = i + 1;
    }
    return -1;
}

fn fn_field(f: int, field: int) -> int {
    return get_int(fns, f * FN_SIZE + field);
}

fn find_pair(table: bytes, n: int, name: int) -> int {
    let mut i: int = 0;
    while i < n {
        if same_name(get_int(table, 2 * i), name) {
            return i;
        }
        i = i + 1;
    }
    return -1;
}

fn find_local(name: int) -> int {
    let mut i: int = nlocals - 1;
    while i >= 0 {
        if same_name(get_int(locals, 4 * i), name) {
            return i;
        }
        i = i - 1;
    }
    return -1;
}

fn add_local(name: int, ty: int, mutable: bool, disp: int) {
    if nlocals >= MAX_LOCALS {
        too_big();
    }
    set_int(locals, 4 * nlocals, name);
    set_int(locals, 4 * nlocals + 1, ty);
    let mut m: int = 0;
    if mutable {
        m = 1;
    }
    set_int(locals, 4 * nlocals + 2, m);
    set_int(locals, 4 * nlocals + 3, disp);
    nlocals = nlocals + 1;
}

// Built-ins: 1 print, 2 print_int, 3 exit, 4 len, 5 alloc, 6 get_int,
// 7 set_int, 8 print_bytes, 9 to_text, 10 file_size, 11 read_file,
// 12 write_file, 13 args, 14 yield, 15 sleep, 16 time, 17 spawn, 18 wait,
// 19 sound, 20 window, 21 draw, 22 event, 23 connect, 24 send,
// 25 receive, 26 close, 27 ping, 28 net_status, 29 connect_tls;
// 0 for another name.
fn builtin(t: int) -> int {
    if tok_is(t, "print") { return 1; }
    if tok_is(t, "print_int") { return 2; }
    if tok_is(t, "exit") { return 3; }
    if tok_is(t, "len") { return 4; }
    if tok_is(t, "alloc") { return 5; }
    if tok_is(t, "get_int") { return 6; }
    if tok_is(t, "set_int") { return 7; }
    if tok_is(t, "print_bytes") { return 8; }
    if tok_is(t, "to_text") { return 9; }
    if tok_is(t, "file_size") { return 10; }
    if tok_is(t, "read_file") { return 11; }
    if tok_is(t, "write_file") { return 12; }
    if tok_is(t, "args") { return 13; }
    if tok_is(t, "yield") { return 14; }
    if tok_is(t, "sleep") { return 15; }
    if tok_is(t, "time") { return 16; }
    if tok_is(t, "spawn") { return 17; }
    if tok_is(t, "wait") { return 18; }
    if tok_is(t, "sound") { return 19; }
    if tok_is(t, "window") { return 20; }
    if tok_is(t, "draw") { return 21; }
    if tok_is(t, "event") { return 22; }
    if tok_is(t, "connect") { return 23; }
    if tok_is(t, "send") { return 24; }
    if tok_is(t, "receive") { return 25; }
    if tok_is(t, "close") { return 26; }
    if tok_is(t, "ping") { return 27; }
    if tok_is(t, "net_status") { return 28; }
    if tok_is(t, "connect_tls") { return 29; }
    return 0;
}

// Parameter types of a built-in, as a text of type numbers.
fn builtin_params(b: int) -> text {
    if b == 1 || b == 4 || b == 10 || b == 27 { return "3"; }
    if b == 2 || b == 3 || b == 5 || b == 15 || b == 18 || b == 26 { return "1"; }
    if b == 23 || b == 29 { return "31"; }
    if b == 24 { return "141"; }
    if b == 25 { return "14"; }
    if b == 17 { return "33"; }
    if b == 6 || b == 19 { return "41"; }
    if b == 7 || b == 8 { return "411"; }
    if b == 9 || b == 21 { return "4"; }
    if b == 20 { return "113"; }
    if b == 11 { return "34"; }
    if b == 12 { return "341"; }
    return "";
}

fn builtin_ret(b: int) -> int {
    if b == 1 || b == 2 || b == 3 || b == 7 || b == 8 || b == 14 || b == 15 || b == 26 { return TY_UNIT; }
    if b == 5 { return TY_BYTES; }
    if b == 9 || b == 13 { return TY_TEXT; }
    return TY_INT;
}

// ==== pass 1: the top level ====

fn ident() -> int {
    if peek() != T_IDENT {
        fail_expected("a name");
    }
    let t: int = pos;
    bump();
    return t;
}

fn parse_type() -> int {
    let t: int = ident();
    if tok_is(t, "int") { return TY_INT; }
    if tok_is(t, "bool") { return TY_BOOL; }
    if tok_is(t, "text") { return TY_TEXT; }
    if tok_is(t, "bytes") { return TY_BYTES; }
    fail_name(t, "unknown type `", t, "`");
    return 0;
}

fn top_name_taken(name: int) -> bool {
    return find_pair(consts, nconsts, name) >= 0 || find_pair(globals, nglobals, name) >= 0;
}

fn function_header(t: int) {
    expect(T_FN);
    let name: int = ident();
    expect(T_LPAREN);
    if nfns >= MAX_FNS {
        too_big();
    }
    let b: int = nfns * FN_SIZE;
    let mut np: int = 0;
    while peek() != T_RPAREN {
        ident();
        expect(T_COLON);
        let ty: int = parse_type();
        if np == MAX_PARAMS {
            fail(t, "too many parameters");
        }
        set_int(fns, b + 6 + np, ty);
        np = np + 1;
        if peek() != T_RPAREN {
            expect(T_COMMA);
        }
    }
    bump();
    let mut ret: int = TY_UNIT;
    if peek() == T_ARROW {
        bump();
        ret = parse_type();
    }
    if peek() != T_LBRACE {
        expect(T_LBRACE);
    }
    let body: int = pos;
    let mut depth: int = 0;
    let mut done: bool = false;
    while !done {
        let k: int = peek();
        if k == T_EOF {
            done = true;
        }
        if k == T_LBRACE {
            depth = depth + 1;
        }
        if k == T_RBRACE {
            depth = depth - 1;
        }
        if depth == 0 {
            done = true;
        } else if !done {
            bump();
        }
    }
    let end: int = pos;
    bump();
    if builtin(name) != 0 || find_fn(name) >= 0 {
        fail_name(t, "function `", name, "` is defined twice");
    }
    set_int(fns, b, t);
    set_int(fns, b + 1, name);
    set_int(fns, b + 2, np);
    set_int(fns, b + 3, ret);
    set_int(fns, b + 4, body);
    set_int(fns, b + 5, end);
    nfns = nfns + 1;
}

fn pass1() {
    pos = 0;
    while peek() != T_EOF {
        let t: int = pos;
        if peek() == T_CONST {
            bump();
            let name: int = ident();
            expect(T_COLON);
            let tt: int = pos;
            if parse_type() != TY_INT {
                fail(tt, "a constant is an int");
            }
            expect(T_ASSIGN);
            let negative: bool = peek() == T_MINUS;
            if negative {
                bump();
            }
            if peek() != T_INT {
                fail_expected("a number");
            }
            let mut value: int = tok(pos, 3);
            bump();
            expect(T_SEMI);
            if negative {
                value = -value;
            }
            if top_name_taken(name) || nconsts >= MAX_NAMES {
                fail_name(t, "`", name, "` is defined twice");
            }
            set_int(consts, 2 * nconsts, name);
            set_int(consts, 2 * nconsts + 1, value);
            nconsts = nconsts + 1;
        } else if peek() == T_VAR {
            bump();
            let name: int = ident();
            expect(T_COLON);
            let ty: int = parse_type();
            expect(T_SEMI);
            if top_name_taken(name) || nglobals >= MAX_NAMES {
                fail_name(t, "`", name, "` is defined twice");
            }
            set_int(globals, 2 * nglobals, name);
            set_int(globals, 2 * nglobals + 1, ty);
            nglobals = nglobals + 1;
        } else {
            function_header(t);
        }
    }
    let mut main: int = -1;
    let mut i: int = 0;
    while i < nfns {
        if tok_is(fn_field(i, 1), "main") {
            main = i;
        }
        i = i + 1;
    }
    if main < 0 {
        lex_fail(1, 1, "no `main` function");
    }
    if fn_field(main, 2) != 0 || fn_field(main, 3) != TY_UNIT {
        fail(fn_field(main, 0), "`main` takes nothing and returns nothing");
    }
}

// ==== pass 2: expressions ====

// rax = the value of a name; returns its type.
fn load_name(t: int) -> int {
    let l: int = find_local(t);
    if l >= 0 {
        load_local(get_int(locals, 4 * l + 3));
        return get_int(locals, 4 * l + 1);
    }
    let g: int = find_pair(globals, nglobals, t);
    if g >= 0 {
        let at: int = mov_rax_imm(0);
        add_reloc(at, 1, g);
        ex("48 8B 00");
        return get_int(globals, 2 * g + 1);
    }
    let c: int = find_pair(consts, nconsts, t);
    if c >= 0 {
        mov_rax_imm(get_int(consts, 2 * c + 1));
        return TY_INT;
    }
    fail_name(t, "unknown name `", t, "`");
    return 0;
}

// Arguments of the call whose `(` is at token `t`.
fn count_args(t: int) -> int {
    let mut j: int = t + 1;
    if kind(j) == T_RPAREN {
        return 0;
    }
    let mut depth: int = 0;
    let mut n: int = 1;
    let mut done: bool = false;
    while !done {
        let k: int = kind(j);
        if k == T_EOF {
            done = true;
        } else if k == T_LPAREN || k == T_LBRACKET || k == T_LBRACE {
            depth = depth + 1;
        } else if k == T_RPAREN || k == T_RBRACKET || k == T_RBRACE {
            if depth == 0 {
                done = true;
            } else {
                depth = depth - 1;
            }
        } else if k == T_COMMA && depth == 0 {
            n = n + 1;
        }
        j = j + 1;
    }
    return n;
}

fn fail_count(t: int, want: int, given: int) {
    err_at(t);
    print("`");
    print_tok(t);
    print("` takes ");
    print_int(want);
    print(" argument(s), ");
    print_int(given);
    print(" given");
    err_end();
}

// Syntax only, no code: before a call is refused for its name or its number
// of arguments, a syntax error in them is reported first, as stage 0 does.
fn syn_args() {
    while peek() != T_RPAREN {
        syn_expr();
        if peek() != T_RPAREN {
            expect(T_COMMA);
        }
    }
}

fn syn_expr() {
    syn_unary();
    while prec(peek()) > 0 {
        bump();
        syn_unary();
    }
}

fn syn_unary() {
    while peek() == T_MINUS || peek() == T_BANG {
        bump();
    }
    let k: int = peek();
    if k == T_INT || k == T_TRUE || k == T_FALSE || k == T_STR {
        bump();
    } else if k == T_LPAREN {
        bump();
        syn_expr();
        expect(T_RPAREN);
        return;
    } else if k == T_IDENT {
        bump();
        if peek() == T_LPAREN {
            bump();
            syn_args();
            bump();
        }
    } else {
        fail_expected("an expression");
    }
    while peek() == T_LBRACKET {
        bump();
        syn_expr();
        expect(T_RBRACKET);
    }
}

// A call to the function named by token `t`; `pos` is at `(`.
fn call(t: int) -> int {
    let b: int = builtin(t);
    let n: int = count_args(pos);
    bump();
    if b == 4 && n == 1 {
        let ty: int = expr();
        if ty != TY_TEXT && ty != TY_BYTES {
            err_at(last_pos);
            print("expected text or bytes, found ");
            print(ty_name(ty));
            err_end();
        }
        if peek() != T_RPAREN {
            expect(T_COMMA);
        }
        bump();
        ex("48 8B 00");
        return TY_INT;
    }
    if b != 0 {
        let params: text = builtin_params(b);
        if n != len(params) {
            syn_args();
            fail_count(t, len(params), n);
        }
        let mut i: int = 0;
        while peek() != T_RPAREN {
            let ty: int = expr();
            check_type(last_pos, params[i] - '0', ty);
            i = i + 1;
            if peek() != T_RPAREN {
                expect(T_COMMA);
                ex("50");
            }
        }
        bump();
        builtin_code(b);
        return builtin_ret(b);
    }
    let f: int = find_fn(t);
    if f < 0 {
        syn_args();
        fail_name(t, "unknown function `", t, "`");
    }
    let np: int = fn_field(f, 2);
    if n != np {
        syn_args();
        fail_count(t, np, n);
    }
    let mut i: int = 0;
    while peek() != T_RPAREN {
        let ty: int = expr();
        check_type(last_pos, fn_field(f, 6 + i), ty);
        ex("50");
        i = i + 1;
        if peek() != T_RPAREN {
            expect(T_COMMA);
        }
    }
    bump();
    rel32("E8", f);
    if np > 0 {
        ex("48 81 C4");
        e32(8 * np);
    }
    return fn_field(f, 3);
}

// The code of a built-in, after its arguments (the last one in rax, the
// others pushed).
fn builtin_code(b: int) {
    if b == 1 {
        ex("48 8B 30 48 8D 78 08");
        sys(SYS_PRINT);
    } else if b == 2 || b == 3 || b == 5 || b == 10 || b == 15 || b == 18 {
        ex("48 89 C7");
        if b == 2 { sys(3); }
        if b == 3 { sys(SYS_EXIT); }
        if b == 5 { sys(4); }
        if b == 10 { sys(5); }
        if b == 15 { sys(10); }
        if b == 18 { sys(13); }
    } else if b == 13 {
        sys(8);
    } else if b == 14 {
        sys(9);
    } else if b == 16 {
        sys(11);
    } else if b == 17 {
        ex("48 89 C6 5F");
        sys(12);
    } else if b == 19 {
        ex("48 89 C6 5F");
        sys(14);
    } else if b == 20 {
        ex("48 89 C2 5E 5F");
        sys(15);
    } else if b == 21 {
        ex("48 89 C7");
        sys(16);
    } else if b == 22 {
        sys(17);
    } else if b == 23 || b == 25 || b == 29 {
        ex("48 89 C6 5F");
        if b == 23 { sys(18); }
        if b == 25 { sys(20); }
        if b == 29 { sys(24); }
    } else if b == 24 {
        ex("48 89 C2 5E 5F");
        sys(19);
    } else if b == 26 || b == 27 {
        ex("48 89 C7");
        if b == 26 { sys(21); }
        if b == 27 { sys(22); }
    } else if b == 28 {
        sys(23);
    } else if b == 11 {
        ex("48 89 C6 5F");
        sys(6);
    } else if b == 12 {
        ex("48 89 C2 5E 5F");
        sys(7);
    } else if b == 6 {
        ex("48 89 C1 58 48 8B 10 48 C1 EA 03 48 39 D1");
        rel32("0F 83", oob);
        ex("48 8B 44 C8 08");
    } else if b == 7 {
        ex("48 89 C2 59 58 48 8B 30 48 C1 EE 03 48 39 F1");
        rel32("0F 83", oob);
        ex("48 89 54 C8 08");
    } else if b == 8 {
        ex("48 89 C2 59 58 48 85 C9");
        rel32("0F 88", oob);
        ex("48 85 D2");
        rel32("0F 88", oob);
        ex("48 89 CE 48 01 D6 48 3B 30");
        rel32("0F 87", oob);
        ex("48 8D 7C 08 08 48 89 D6");
        sys(SYS_PRINT);
    }
    // 9, to_text: nothing to do
}

fn primary() -> int {
    let t: int = pos;
    let k: int = peek();
    let mut ty: int = 0;
    if k == T_INT {
        bump();
        mov_rax_imm(tok(t, 3));
        ty = TY_INT;
    } else if k == T_TRUE || k == T_FALSE {
        bump();
        if k == T_TRUE {
            mov_rax_imm(1);
        } else {
            mov_rax_imm(0);
        }
        ty = TY_BOOL;
    } else if k == T_STR {
        bump();
        load_text(text_of_tok(t));
        ty = TY_TEXT;
    } else if k == T_LPAREN {
        bump();
        let inner: int = expr();
        expect(T_RPAREN);
        return inner;
    } else if k == T_IDENT {
        bump();
        if peek() == T_LPAREN {
            ty = call(t);
        } else {
            ty = load_name(t);
        }
    } else {
        fail_expected("an expression");
    }
    last_pos = t;
    while peek() == T_LBRACKET {
        let b: int = pos;
        bump();
        if ty != TY_TEXT && ty != TY_BYTES {
            err_at(last_pos);
            print("expected text or bytes, found ");
            print(ty_name(ty));
            err_end();
        }
        ex("50");
        let it: int = expr();
        check_type(last_pos, TY_INT, it);
        expect(T_RBRACKET);
        ex("48 89 C1 58 48 3B 08");
        rel32("0F 83", oob);
        ex("0F B6 44 08 08");
        ty = TY_INT;
        last_pos = b;
    }
    return ty;
}

fn unary() -> int {
    let t: int = pos;
    if peek() == T_MINUS {
        bump();
        let ty: int = unary();
        check_type(last_pos, TY_INT, ty);
        ex("48 F7 D8");
        last_pos = t;
        return TY_INT;
    }
    if peek() == T_BANG {
        bump();
        let ty: int = unary();
        check_type(last_pos, TY_BOOL, ty);
        ex("48 83 F0 01");
        last_pos = t;
        return TY_BOOL;
    }
    return primary();
}

fn prec(k: int) -> int {
    if k == T_OROR { return 1; }
    if k == T_ANDAND { return 2; }
    if k == T_EQEQ || k == T_NE { return 3; }
    if k == T_LT || k == T_LE || k == T_GT || k == T_GE { return 4; }
    if k == T_PLUS || k == T_MINUS { return 5; }
    if k == T_STAR || k == T_SLASH || k == T_PERCENT { return 6; }
    return 0;
}

// cmp rax, rcx; setcc al; movzx rax, al
fn compare(cc: text) {
    ex("48 39 C8 0F");
    ex(cc);
    ex("C0 48 0F B6 C0");
}

// Precedence climbing, the same tree shape as stage 0, emitted as it goes.
fn binary(min: int) -> int {
    let mut lt: int = unary();
    let mut lpos: int = last_pos;
    let mut going: bool = true;
    while going {
        let k: int = peek();
        let p: int = prec(k);
        if p == 0 || p < min {
            going = false;
        } else {
            let op: int = pos;
            bump();
            if k == T_ANDAND || k == T_OROR {
                check_type(lpos, TY_BOOL, lt);
                let end: int = new_label();
                ex("48 85 C0");
                if k == T_ANDAND {
                    rel32("0F 84", end);
                } else {
                    rel32("0F 85", end);
                }
                let rt: int = binary(p + 1);
                check_type(last_pos, TY_BOOL, rt);
                bind(end);
                lt = TY_BOOL;
            } else {
                if k == T_EQEQ || k == T_NE {
                    if lt != TY_INT && lt != TY_BOOL {
                        err_at(op);
                        print("cannot compare ");
                        print(ty_name(lt));
                        print(" values");
                        err_end();
                    }
                } else {
                    check_type(lpos, TY_INT, lt);
                }
                ex("50");
                let rt: int = binary(p + 1);
                if k == T_EQEQ || k == T_NE {
                    check_type(last_pos, lt, rt);
                } else {
                    check_type(last_pos, TY_INT, rt);
                }
                ex("48 89 C1 58");
                if k == T_PLUS { ex("48 01 C8"); }
                if k == T_MINUS { ex("48 29 C8"); }
                if k == T_STAR { ex("48 0F AF C1"); }
                if k == T_SLASH { ex("48 99 48 F7 F9"); }
                if k == T_PERCENT { ex("48 99 48 F7 F9 48 89 D0"); }
                if k == T_LT { compare("9C"); }
                if k == T_LE { compare("9E"); }
                if k == T_GT { compare("9F"); }
                if k == T_GE { compare("9D"); }
                if k == T_EQEQ { compare("94"); }
                if k == T_NE { compare("95"); }
                if p >= 5 {
                    lt = TY_INT;
                } else {
                    lt = TY_BOOL;
                }
            }
            lpos = op;
        }
    }
    last_pos = lpos;
    return lt;
}

fn expr() -> int {
    return binary(0);
}

// ==== pass 2: statements ====

// For a statement starting `name[`: 0 when it has no `=` (an expression),
// 1 for `name[index] = value`, 2 for another `... = value`.
fn index_assign_ahead() -> int {
    let mut j: int = pos + 1;
    let mut depth: int = 0;
    let mut first_end: int = -1;
    while true {
        let k: int = kind(j);
        if k == T_EOF {
            return 0;
        }
        if k == T_LPAREN || k == T_LBRACKET || k == T_LBRACE {
            depth = depth + 1;
        }
        if k == T_RPAREN || k == T_RBRACKET || k == T_RBRACE {
            depth = depth - 1;
            if depth < 0 {
                return 0;
            }
            if depth == 0 && first_end < 0 {
                first_end = j;
            }
        }
        if depth == 0 && k == T_SEMI {
            return 0;
        }
        if depth == 0 && k == T_ASSIGN {
            if j == first_end + 1 {
                return 1;
            }
            return 2;
        }
        j = j + 1;
    }
    return 0;
}

fn block() -> bool {
    expect(T_LBRACE);
    let saved: int = nlocals;
    let mut last: bool = false;
    while peek() != T_RBRACE {
        if peek() == T_EOF {
            expect(T_RBRACE);
        }
        last = stmt();
    }
    bump();
    nlocals = saved;
    return last;
}

// One statement; true when it always returns.
fn stmt() -> bool {
    let t: int = pos;
    let k: int = peek();
    if k == T_LET {
        bump();
        let mut m: bool = false;
        if peek() == T_MUT {
            bump();
            m = true;
        }
        let name: int = ident();
        expect(T_COLON);
        let ty: int = parse_type();
        expect(T_ASSIGN);
        let got: int = expr();
        check_type(last_pos, ty, got);
        expect(T_SEMI);
        frame_next = frame_next + 1;
        let disp: int = -8 * frame_next;
        store_local(disp);
        add_local(name, ty, m, disp);
        return false;
    }
    if k == T_IF {
        bump();
        let else_l: int = new_label();
        let end: int = new_label();
        let c: int = expr();
        check_type(last_pos, TY_BOOL, c);
        ex("48 85 C0");
        rel32("0F 84", else_l);
        let r1: bool = block();
        rel32("E9", end);
        bind(else_l);
        let mut r2: bool = false;
        let mut has_else: bool = false;
        if peek() == T_ELSE {
            bump();
            has_else = true;
            if peek() == T_IF {
                let saved: int = nlocals;
                r2 = stmt();
                nlocals = saved;
            } else {
                r2 = block();
            }
        }
        bind(end);
        return has_else && r1 && r2;
    }
    if k == T_WHILE {
        bump();
        let top: int = new_label();
        let end: int = new_label();
        bind(top);
        let c: int = expr();
        check_type(last_pos, TY_BOOL, c);
        ex("48 85 C0");
        rel32("0F 84", end);
        block();
        rel32("E9", top);
        bind(end);
        return false;
    }
    if k == T_RETURN {
        bump();
        if peek() == T_SEMI {
            if ret_type != TY_UNIT {
                err_at(t);
                print("`return` needs a ");
                print(ty_name(ret_type));
                err_end();
            }
        } else {
            let got: int = expr();
            if ret_type == TY_UNIT {
                fail(last_pos, "this function returns nothing");
            }
            check_type(last_pos, ret_type, got);
        }
        expect(T_SEMI);
        epilogue();
        return true;
    }
    let mut shape: int = 0;
    if k == T_IDENT && kind(pos + 1) == T_LBRACKET {
        shape = index_assign_ahead();
    }
    if shape == 2 {
        fail(t, "only `name[index] = value` can change a byte");
    }
    if shape == 1 {
        let vt: int = load_name(t);
        if vt != TY_BYTES {
            err_at(t);
            print("only bytes can change: `");
            print_tok(t);
            print("` is ");
            print(ty_name(vt));
            err_end();
        }
        ex("50");
        bump();
        bump();
        let it: int = expr();
        check_type(last_pos, TY_INT, it);
        expect(T_RBRACKET);
        ex("50");
        expect(T_ASSIGN);
        let v: int = expr();
        check_type(last_pos, TY_INT, v);
        expect(T_SEMI);
        ex("48 89 C2 59 58 48 3B 08");
        rel32("0F 83", oob);
        ex("88 54 08 08");
        return false;
    }
    if k == T_IDENT && kind(pos + 1) == T_ASSIGN {
        bump();
        bump();
        let l: int = find_local(t);
        let g: int = find_pair(globals, nglobals, t);
        if l >= 0 {
            if get_int(locals, 4 * l + 2) == 0 {
                fail_name(t, "`", t, "` cannot change: declare it with `let mut`");
            }
        } else if g < 0 {
            if find_pair(consts, nconsts, t) >= 0 {
                fail_name(t, "`", t, "` cannot change: it is a constant");
            }
            fail_name(t, "unknown name `", t, "`");
        }
        let got: int = expr();
        let p: int = last_pos;
        expect(T_SEMI);
        if l >= 0 {
            check_type(p, get_int(locals, 4 * l + 1), got);
            store_local(get_int(locals, 4 * l + 3));
        } else {
            check_type(p, get_int(globals, 2 * g + 1), got);
            let at: int = mov_rcx_imm(0);
            add_reloc(at, 1, g);
            ex("48 89 01");
        }
        return false;
    }
    expr();
    expect(T_SEMI);
    return false;
}

fn function(f: int) {
    bind(f);
    let mut lets: int = 0;
    let mut i: int = fn_field(f, 4);
    while i < fn_field(f, 5) {
        if kind(i) == T_LET {
            lets = lets + 1;
        }
        i = i + 1;
    }
    prologue(lets);
    // Parameters: pushed left to right, so the first is the highest.
    nlocals = 0;
    let np: int = fn_field(f, 2);
    pos = fn_field(f, 0) + 3;
    let mut n: int = 0;
    while n < np {
        let name: int = pos;
        add_local(name, fn_field(f, 6 + n), false, 16 + 8 * (np - 1 - n));
        // name : type [,]
        pos = pos + 3;
        if peek() == T_COMMA {
            bump();
        }
        n = n + 1;
    }
    ret_type = fn_field(f, 3);
    frame_next = 0;
    pos = fn_field(f, 4);
    let returns: bool = block();
    epilogue();
    if ret_type != TY_UNIT && !returns {
        err_at(fn_field(f, 0));
        print("function `");
        print_tok(fn_field(f, 1));
        print("` must end with `return` of a ");
        print(ty_name(ret_type));
        err_end();
    }
}

fn pass2() {
    let mut f: int = 0;
    while f < nfns {
        new_label();
        f = f + 1;
    }
    oob = new_label();
    let mut main: int = 0;
    f = 0;
    while f < nfns {
        if tok_is(fn_field(f, 1), "main") {
            main = f;
        }
        f = f + 1;
    }
    // Entry: call main, then exit(0).
    rel32("E8", main);
    mov_rax_imm(0);
    ex("48 89 C7");
    sys(SYS_EXIT);
    ex("0F 0B");
    // Shared: a bad index prints a message and ends the program.
    bind(oob);
    load_text(text_of("index out of bounds\n"));
    ex("48 8B 30 48 8D 78 08");
    sys(SYS_PRINT);
    mov_rax_imm(OUT_OF_BOUNDS_EXIT);
    ex("48 89 C7");
    sys(SYS_EXIT);
    ex("0F 0B");
    f = 0;
    while f < nfns {
        function(f);
        f = f + 1;
    }
}

// ==== the .jx file ====

fn finish(out_path: text) {
    let mut i: int = 0;
    while i < nfixups {
        let at: int = get_int(fixups, 2 * i);
        let target: int = get_int(labels, get_int(fixups, 2 * i + 1));
        put(code, at, target - (at + 4), 4);
        i = i + 1;
    }
    // The code has pages of its own: they are run, the data's are written.
    let data_at: int = (code_len + 4095) / 4096 * 4096;
    let globals_at: int = data_at + data_len;
    i = 0;
    while i < nrelocs {
        let at: int = get_int(relocs, 3 * i);
        let v: int = get_int(relocs, 3 * i + 2);
        if get_int(relocs, 3 * i + 1) == 0 {
            put(code, at, BASE + data_at + v, 8);
        } else {
            put(code, at, BASE + globals_at + 8 * v, 8);
        }
        i = i + 1;
    }
    let image: int = data_at + data_len;
    let out: bytes = alloc(32 + image);
    out[0] = 'J';
    out[1] = 'X';
    out[2] = 1;
    put(out, 8, image, 4);
    put(out, 12, 8 * nglobals, 4);
    put(out, 20, data_at, 4);
    i = 0;
    while i < code_len {
        out[32 + i] = code[i];
        i = i + 1;
    }
    while i < data_at {
        out[32 + i] = 204;
        i = i + 1;
    }
    i = 0;
    while i < data_len {
        out[32 + data_at + i] = data[i];
        i = i + 1;
    }
    if write_file(out_path, out, len(out)) != 0 {
        print("jlc: cannot write ");
        print(out_path);
        print("\n");
        exit(1);
    }
}

fn main() {
    let a: text = args();
    path = word(a, 0);
    let out_path: text = word(a, 1);
    if len(path) == 0 || len(out_path) == 0 || len(word(a, 2)) != 0 {
        print("usage: jlc <input.jl> <output.jx>\n");
        exit(2);
    }
    let size: int = file_size(path);
    if size < 0 {
        print("jlc: cannot read ");
        print(path);
        print("\n");
        exit(1);
    }
    src = alloc(size);
    if read_file(path, src) != size {
        print("jlc: cannot read ");
        print(path);
        print("\n");
        exit(1);
    }
    code = alloc(CODE_MAX);
    data = alloc(DATA_MAX);
    labels = alloc(MAX_LABELS * 8);
    fixups = alloc(MAX_FIXUPS * 16);
    relocs = alloc(MAX_RELOCS * 24);
    fns = alloc(MAX_FNS * FN_SIZE * 8);
    consts = alloc(MAX_NAMES * 16);
    globals = alloc(MAX_NAMES * 16);
    locals = alloc(MAX_LOCALS * 32);
    lex();
    pass1();
    pass2();
    finish(out_path);
}
