# What protects arcane, and what does not

This page says what jinxed, arcane's kernel, does to keep a program that is
wrong or hostile from hurting the others, which of it depends on the CPU, and
what is **not** covered. `tests/linux/protect.c` and `tests/hostile/` try each
protection from a program; `tools/test-section.sh protections hostile` runs them.

## Between a program and jinxed

- Programs run in ring 3, each in its own address space. jinxed's memory is in
  every one of them, for jinxed alone.
- Programs reach jinxed by its system calls only. Every address and length a
  program gives is checked against what it has mapped, and the right to write
  it (`process::user_bytes` and `user_room` for arcane's own programs,
  `lx::mem::user` and `peek` for Linux programs). There is no other way in
  jinxed's code to a program's addresses.
- The registers of a program are its own: jinxed gives back what was there and
  never leaves a value of its own in one.

## With the CPU's help

Each is turned on where the CPU has it (CPUID), on every CPU of the machine
before a program runs there, again after a suspend, and arcane works without
all of them.

| Protection | What it does | CPUs |
|---|---|---|
| **NX** | Memory is run only if it is code. | all but the first x86-64 ones (it can be off in the firmware's settings) |
| **WP** | What is read only is so for jinxed too. | all |
| **SMEP** | jinxed never runs a program's page. | Intel since 2012, AMD since 2015 |
| **SMAP** | jinxed can't touch a program's page unless a checked call opened them. | Intel since 2014, AMD since 2017 |
| **UMIP** | A program can't ask where jinxed's descriptor tables are. | Intel since 2019, AMD since 2019 |

### Written or run, not both

- **jinxed**: its code is read only, its constants are read only and not run,
  everything else (data, stacks, the map of all memory, devices, the screen)
  is written and not run. One page is the exception, while a CPU starts (at
  boot, and after a suspend): the code it begins with.
- **Linux programs**: a page is run only if the program file, `mmap` or
  `mprotect` said `PROT_EXEC`. The stack and the heap are not. A program that
  makes code (Firefox, Wine, Mesa) asks, and gets it; it may ask for both at
  once, as on Linux.
  `PT_GNU_STACK` is followed. An i386 program without one is from before NX: all
  it can read it can run (`READ_IMPLIES_EXEC`, which `personality` gives too).
- **`.jx` programs**: the file says how long its code is (`code_size`); that is
  read only, all else is not run. A file made before that field says nothing,
  and its image, but not its stack or heap, can be written and run.
- A program that jumps into its data ends with SIGSEGV (`SEGV_ACCERR`), or
  handles it; jsh says "jump to memory that is not code".
- If jinxed itself breaks one of these rules, the panic screen names it.

### Places nobody can guess

Every Linux program has its image (28 bits for a PIE), its libraries and
mappings (26), its loader (26), its stack (22) and its heap (13) somewhere else
at each start; i386 programs have 8 bits, as on Linux. A program linked at a
fixed address stays there. `personality(ADDR_NO_RANDOMIZE)` turns it off. The
numbers come from jinxed's random generator. A `fork` keeps its parent's places,
`exec` takes new ones. A `.jx` program has its stack (10 bits) and its heap (12)
at random places, its image at a fixed one: the format has no relocations.
jinxed itself is at a fixed address.

### Kernel stacks

The page below each task's kernel stack, below each CPU's own ones (for double faults
and machine checks, and for when it has no task) and below the one jinxed starts on is not mapped: a stack that
overflows stops arcane there instead of writing over something else.

## The big registers

Programs have AVX, AVX2 and AVX-512 where the CPU has them. jinxed uses none
itself; it keeps x87, SSE, AVX and AVX-512 registers for each task with
`xsave`, at every switch and not at the next use, so what one program computed
is never in another's registers, not even for a CPU that guesses (LazyFP). A
signal frame has them as Linux lays them out. What a program writes in that frame
is cleaned before the CPU loads it. AMX and memory protection keys are not on.

## Several CPUs

Programs run on all CPUs at once, so a program's threads can change its memory,
or take it away, while jinxed serves another of its calls:

- jinxed itself runs on one CPU at a time (one lock), so what is mapped, and
  each program's tables, stay as they were checked until the call ends or waits.
- What a program's memory holds is copied before it is checked, where a change
  after the check would matter: paths, lists of buffers, seccomp filters.
- A page that is taken away or made read only is forgotten by all CPUs before
  the call ends and before its memory is used again. A CPU that does not answer
  within 10 s stops arcane.
- A new page is filled before the program's other threads can see it.
- A task ended by another CPU has left its memory before that is freed.

Programs can still slow each other: calls and faults go one after the other.

## What a program gives up

A Linux program can give up system calls for good, for itself and what it
starts (seccomp, `tests/linux/sandbox.c`). There are no namespaces: a program
that asks for them gets EPERM. A program can trace (`ptrace`) and read the
memory of any Linux program jsh started with it, but not across the walls of
one kept apart, nor an arcane program.

## CPUs that guess (Spectre and the others)

Done, as it costs next to nothing:

- Every way into jinxed clears the general registers once they are saved, so a
  wrong guess in jinxed finds no value of the program's in them. (The keyboard's
  and the mouse's interrupts, which take nothing from a program, clear only the
  flags.)
- jinxed does not use `swapgs`, so the attack on it (and its `lfence`) does not
  apply. It will the day jinxed keeps data for each CPU in GS.

**Not done**, so on a CPU that has the fault a program that knows how can read
memory that is not its own:

- **Meltdown** (Intel before about 2019): jinxed's memory, thus all memory, is
  mapped while a program runs. It would take page tables of their own.
- **Spectre 1** (all CPUs): checks of lengths are not followed by a barrier.
- **Spectre 2 and its kin** (Retbleed, branch history): no IBRS, IBPB, STIBP or
  retpolines, and the branch predictor is not emptied at a switch.
- **MDS, L1TF, TAA** and others that read the CPU's buffers: these are not
  emptied, and the microcode is the firmware's. Two programs, or one and jinxed,
  may run on the two threads of one core at the same time, which makes these
  easier; turn hyper-threading off in the firmware's settings to prevent that.

Do not run a program you do not trust beside secrets on such a PC.

## What the user lets a program do

- To use the camera or the microphone, or to be reached from the network, a
  Linux program needs the user's yes, given once and kept. Nothing records
  while the screen is locked but what did before, nor in a text session, where
  no sign would show it.
- That yes belongs to a path, not to what runs. Any program can start an allowed
  `arecord` or `ffmpeg` and take what it writes: allow a tool like these only
  if you would allow all the others.
- When the file at that path, or a folder it is in, is written, replaced,
  moved or deleted, the yes is forgotten, and the user is asked again: after an
  update too. A program can still change what an allowed one loads, a library
  or a script beside it.
- A question takes no click in its first second, nor in the second after the
  notes moved: a program cannot slide it under the pointer.
- A program the user did not start as one of arcane's own drags to other windows
  only files it may read, and no folders.

## Other limits

- With SMAP, a call opens the program's memory at the first checked access and
  it stays open until the call ends, not just for the copy. It is done by the
  flags (`pushfq`, `popfq`), which every CPU has, and not by `stac`: some 40
  cycles each time, measured on a server's CPU.
- A Linux program's pages are also in jinxed's map of all memory, where jinxed
  reads and writes many of them after its checks: SMAP does not watch that way.
- QEMU before 9.1 without KVM wrongly has SMAP stop a program's own `iretq` (Wine
  uses it). There, each CPU turns SMAP off at its first one, until the next start.
- Linux programs all run as the same user: what keeps their files apart is where
  jinxed lets them go, not an owner. A program can stop another one.
- There is no secure boot, and disks are not encrypted.
- `SGDT`, `SIDT`, `SLDT`, `SMSW` and `STR` give a Linux program the same made-up
  answers as Linux; on a CPU without UMIP they give the real ones.
