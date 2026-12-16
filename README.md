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
tools/test-boot.sh    # headless boot tests: boot, panic screen, typing in jyu, a jsh session
(cd kiro && cargo test --lib --target x86_64-unknown-linux-gnu)   # host tests
```

## Status

- **M0** done: jiro-boot loads kiro in 64-bit mode.
- **M1** done: memory map from the BIOS, frame allocator, kiro's own 4 KiB page tables (page 0 unmapped), IDT and panic screen.
- **M2** done: jyu terminal — PS/2 keyboard (US QWERTY), line editing, 1000-line command history (Up/Down), Tab completion, Ctrl+C, Ctrl+L, scrolling. Built-in commands until jsh (M3): `help`, `clear`, `about`, `history`.
- **M3** done: jsh, the jiro shell — `help`, `ls`, `cat`, `cd`, `where`, `run` (programs in M4), `clear`, `about`, `history` — over a read-only in-memory `/jiro` tree, with Tab completion of commands and paths.

![jsh (M3)](docs/m3-jsh.png)

![jiro M1: boot log and panic screen](docs/m1-screens.png)

## Desktop mockup (future)

A first look at a possible graphical desktop (not part of v0.1): `docs/mockups/desktop.html`.

![jiro desktop mockup](docs/mockups/desktop.png)
