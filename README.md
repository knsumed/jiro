# jiro

A from-scratch operating system. Not based on Linux, Unix or BSD.

- Terminal: **jyu** (replaces the tty)
- Shell: **jsh**
- Kernel: **kiro**
- Bootloader: **jiro-boot**
- Language: **jiro-lang** (`jl`)
- Target: x86_64, tested in QEMU

Design: see `docs/superpowers/specs/2026-12-15-jiro-design.md`.

## Build and run (M0)

Needs: `nasm`, Rust with the `x86_64-unknown-none` target, `objcopy`, `qemu-system-x86_64`.

```
rustup target add x86_64-unknown-none
tools/build.sh        # -> build/jiro.img
tools/run-qemu.sh     # boot in a QEMU window (JIRO_CURSES=1 for text mode)
tools/test-boot.sh    # headless boot test (serial + screen)
(cd kiro && cargo test --lib --target x86_64-unknown-linux-gnu)   # host tests
```

![jiro M0 boot screen](docs/m0-screen.png)
