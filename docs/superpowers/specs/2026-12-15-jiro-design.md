# jiro — Design (v0.1)

## Intent

jiro is a from-scratch operating system. It is not based on Linux, Unix or BSD: no POSIX, no inherited kernel, no inherited ABI. The goal of v0.1 is to boot to a terminal called **jyu** (which replaces the tty) and run a small shell, **jsh**, on x86_64 under QEMU. The project is open source and is written by one person with an assistant.

Priority: day-to-day usability in the terminal, kept small enough to understand and document.

## Goals (v0.1)

- Boot on x86_64 in QEMU through **jiro-boot**, our own bootloader.
- Start **kiro**, a micro-kernel, which sets up paging and a cooperative scheduler on one core.
- Show a jiro splash screen, then drop into **jyu**: 80x25 text, 8x16 font, white on black, 16 colors, blinking cursor, scrolling, 1000-line history, Tab completion.
- Run the shell **jsh** with four commands: `ls`, `cat`, `run`, `help`.
- Read and write a simple text-based file system under `/jiro`.
- Run `.jx` binaries with a jiro-specific format.
- Ship **jiro-lang** (`jl`), a compiled language: strict types, Rust-like memory safety, manual memory management, minimal standard library. The first program prints "Hello jiro".
- Keyboard: PS/2, QWERTY US. Drivers written in-house. Output: VGA text mode.
- Panic screen with a readable error code.
- English manual, written from the start.
- Tests for each module, added as it is written.

## Non-goals (v0.1)

- Networking, sound, mouse, graphical windows, USB.
- Multiple users and passwords.
- Multi-core.
- Package manager.
- Clock with timezone (UTC clock only, if at all).
- Editor beyond what is needed for manual testing (planned for v0.2).

## Anti-goals

- No Linux, Unix, BSD or POSIX code, headers, syscall numbers or naming. Nothing copied from them.
- No tty naming. The terminal is always jyu.
- No dependency on a foreign operating system at runtime.
- No hidden complexity that the manual cannot explain.

## Constraints

- Single person, assisted. Time budget: first milestone in weeks, not months.
- x86_64 only in v0.1. Hardware tested only in QEMU.
- The compiler and language are built in-house, so the bootstrap path must be explicit (see How it gets made).

## Approaches considered

1. **Own language from the start (chosen for the kernel, staged).** Write kiro in a stage-0 compiler written in Rust, then move to jiro-lang as soon as it can compile itself. Trade-off: more work up front, but matches the wish for a language of our own.
2. **Kernel in Rust forever.** Fastest to a working kernel. Rejected: the user asked for a language of our own that is better than Rust for this purpose.
3. **Kernel in C.** Familiar and small toolchain. Rejected for the same reason, and because C's memory model is the one we want to improve.

Chosen: approach 1.

## Architecture

```
jiro-boot   (real mode -> long mode, loads kiro, passes memory map)
  |
kiro        (micro-kernel: paging, scheduler, IPC, panic, minimal syscalls)
  |
drivers     (PS/2 keyboard, VGA text: user-space processes talking to kiro)
  |
jyu         (terminal: owns the screen buffer, input queue, history, completion)
  |
jsh         (shell: parses commands, calls ls / cat / run / help)
  |
fs          (jiro file system, text-based metadata, mounted at /jiro)
```

### Boot path (jiro-boot)

- Written in assembly and jiro-lang stage 0 where needed.
- Loads kiro into memory, sets up 4-level paging, switches to 64-bit mode.
- Prints the jiro splash, then hands control to kiro with a memory map.

### Kernel (kiro)

- Micro-kernel: only address spaces, threads, IPC, interrupts, and the panic handler run in kernel mode.
- Virtual memory: 4 KiB pages, per-process address spaces.
- Scheduler: cooperative, round-robin on yield, one core.
- Errors: a panic prints a code and the register dump on the jyu screen.

### Terminal (jyu)

- Owns the 80x25 grid. Each cell is a character plus a 4-bit foreground and background color.
- Input: keystrokes come from the keyboard driver as events, not as bytes.
- History: 1000 lines, navigated with Up and Down.
- Completion: Tab completes file names in the current directory.
- Scroll: when the cursor passes the last row, the buffer shifts up one line.

### Shell (jsh)

- Commands: `ls [path]`, `cat <file>`, `run <program>`, `help`.
- Syntax: plain words, no flags. Example: `ls /jiro/home`.

### File system

- Text-based metadata, readable in jyu.
- Mounted at `/jiro`. Directories: `/jiro/home` (the single user's space), `/jiro/system` (installed programs).
- Journaling is out of scope for v0.1.

### Program format (.jx)

- Own binary layout: header (magic `JX`, version, entry offset, section table) followed by code and data sections.
- Loaded by kiro into a new address space; `run` executes it.

### Language (jiro-lang, `jl`)

- Strict static types: integers, text, booleans, fixed-size arrays, structs.
- Memory: manual, with ownership checks at compile time (Rust-like borrow rules, no garbage collector).
- Standard library (minimal): byte arrays, text, file read, print.
- Stage 0: written in Rust, compiles jl to `.jx`. Stage 1: jl compiles itself. Stage 0 is retired once stage 1 reproduces its own output.

## How it gets made (my calls)

- Repository: `knsumed/jiro`, default branch `main`, open source.
- Language for jiro-boot and kiro during v0.1: stage 0 of jiro-lang, with assembly stubs. Until jiro-lang exists, the first bootable image uses Rust `no_std` only as a scaffold and is replaced.
- Build: a single script, `tools/build.sh`, producing a disk image; runs under `tools/run-qemu.sh`.
- Tests: unit tests for each module, plus a QEMU boot test that checks the jyu prompt appears.
- Docs: `docs/manual/` in English, updated with each feature.
- Licence: to be chosen before the first public release (open source, licence name not yet decided).

## Milestones

1. **M0 — Scaffold.** Repo, build script, QEMU runner. Image boots and prints "jiro" in VGA text.
2. **M1 — jiro-boot + kiro.** Long mode, paging, panic screen.
3. **M2 — jyu.** Keyboard driver, terminal grid, history, scroll, Tab.
4. **M3 — jsh.** `help`, `ls`, `cat` over an in-memory `/jiro`.
5. **M4 — jiro-lang stage 0 and `run`.** `.jx` loader, "Hello jiro" program.
6. **M5 — File system on disk.** Read and write files on a virtual disk.
7. **M6 — jiro-lang stage 1.** Self-hosting compiler.

v0.1 is done at M4 (boot to jyu, run hello from jsh). M5 and M6 are part of v0.1 if time allows, otherwise v0.2.

## Left to the builder

- Exact `.jx` header layout.
- Keyboard scancode table (PS/2 set 1, US QWERTY).
- Panic code numbering.
- Which assembly is used for the 16-bit to 64-bit switch.
- Licence choice (see above).
