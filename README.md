# jiro

A from-scratch operating system. Not based on Linux, Unix or BSD.

- Terminal: **jyu** (replaces the tty)
- Shell: **jsh**
- Kernel: **kiro**
- Bootloader: **jiro-boot**
- Language: **jiro-lang** (`jl`)
- Target: x86_64, tested in QEMU

Design: see `docs/superpowers/specs/2026-12-15-jiro-design.md`.

## Build and run

Needs: `nasm`, Rust with the `x86_64-unknown-none` target, `objcopy`, `qemu-system-x86_64`.

```
rustup target add x86_64-unknown-none
tools/build.sh        # -> build/jiro.img
tools/run-qemu.sh     # boot in a QEMU window (JIRO_CURSES=1 for text mode)
tools/test-boot.sh    # headless boot tests: boot, panic screen, typing in jyu, a jsh session, programs
(cd kiro && cargo test --lib --target x86_64-unknown-linux-gnu)   # host tests (also in jx/ and jlc/: cargo test)
```

## Status

- **M0** done: jiro-boot loads kiro in 64-bit mode.
- **M1** done: memory map from the BIOS, frame allocator, kiro's own 4 KiB page tables (page 0 unmapped), IDT and panic screen.
- **M2** done: jyu terminal — PS/2 keyboard (US QWERTY), line editing, 1000-line command history (Up/Down), Tab completion, Ctrl+C, Ctrl+L, scrolling. Built-in commands until jsh (M3): `help`, `clear`, `about`, `history`.
- **M3** done: jsh, the jiro shell — `help`, `ls`, `cat`, `cd`, `where`, `run`, `clear`, `about`, `history` — over a read-only in-memory `/jiro` tree, with Tab completion of commands and paths.
- **M4** done (**v0.1**): programs. `jlc`, the stage-0 jiro-lang compiler, turns `programs/*.jl` into `.jx` files; the build puts them in `/jiro/system/programs`. `run hello` loads the program into its own pages, runs it in ring 3 with syscalls on `int 0x4a` (print, print_int, exit), and gets back to jsh when it exits. A crashing program is stopped and jiro keeps going.

![programs (M4)](docs/m4-programs.png)

## jiro-lang (stage 0)

```
// programs/count.jl
fn square(x: int) -> int {
    return x * x;
}

fn main() {
    let mut i: int = 1;
    while i <= 5 {
        print_int(square(i));
        if i < 5 {
            print(" ");
        }
        i = i + 1;
    }
    print("\n");
}
```

Types: `int` (64-bit), `bool`, `text`. Functions, `let` / `let mut`, `if` / `else`, `while`, `return`, arithmetic and comparisons, `&&` / `||` / `!`. Built-ins: `print`, `print_int`, `exit`. Compile by hand with `jlc/target/release/jlc programs/hello.jl -o build/programs/hello.jx` (`tools/build.sh` does it for every program). Stage 0 is written in Rust; jiro-lang is meant to compile itself in M6.

The `.jx` format: a 32-byte header (magic `JX 01 00`, entry, image size, zeroed size, stack size), then the image, loaded at `0x4000_0000`. See `jx/src/lib.rs`.

![jiro M1: boot log and panic screen](docs/m1-screens.png)

## Desktop mockup (future)

A first look at a possible graphical desktop (not part of v0.1): `docs/mockups/desktop.html`.

![jiro desktop mockup](docs/mockups/desktop.png)
