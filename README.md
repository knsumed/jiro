# arcane

A from-scratch operating system. Not based on Linux, Unix or BSD.

- Terminal: **jyu** (replaces the tty)
- Shell: **jsh**
- Kernel: **jinxed**
- Bootloader: **arcane-boot**
- Language: **jinx-lang** (`jl`)
- Target: x86_64, tested in QEMU

Design: see `docs/superpowers/specs/2026-12-15-jiro-design.md`; what comes next: `docs/superpowers/specs/2026-12-16-jiro-roadmap.md`. License: MIT, but for the icons (GPL-3.0) and the font (OFL-1.1): see The desktop.

## Build and run

Needs: `nasm`, a C compiler (`cc`), Rust with the `x86_64-unknown-none` and `x86_64-unknown-uefi` targets, `python3`, `objcopy`, `qemu-system-x86_64`.

```
rustup target add x86_64-unknown-none x86_64-unknown-uefi
tools/build.sh        # -> build/arcane.img (boot), build/arcane-disk.img (files) and build/arcane.iso (UEFI, USB stick, Ventoy)
tools/run-qemu.sh     # boot in a QEMU window, on the desktop (ARCANE_CURSES=1 for jyu in this terminal, ARCANE_AUDIO=off for no sound); your files: build/my-disk.img
tools/test-boot.sh    # headless boot tests: boot, panic screen, jyu, jsh, programs, files, reboot, no disk, self-hosting, tasks, services, sound, hostile programs, the desktop, UEFI, the ISO, USB
tools/test-jl.sh      # the jinx-lang compiler: stage 1 against stage 0, the fixpoint, error messages
(cd jinxed && cargo test --lib --target x86_64-unknown-linux-gnu)   # host tests (also in jx/, jlc/, and jfs/: cargo test --features std)
```

## Status

- **M0** done: arcane-boot loads jinxed in 64-bit mode.
- **M1** done: memory map from the BIOS, frame allocator, jinxed's own 4 KiB page tables (page 0 unmapped), IDT and panic screen.
- **M2** done: jyu terminal — PS/2 keyboard (US QWERTY), line editing, 1000-line command history (Up/Down), Tab completion, Ctrl+C, Ctrl+L, scrolling. Built-in commands until jsh (M3): `help`, `clear`, `about`, `history`.
- **M3** done: jsh, the arcane shell — `help`, `ls`, `cat`, `cd`, `where`, `run`, `clear`, `about`, `history` — over a read-only in-memory `/arcane` tree, with Tab completion of commands and paths.
- **M4** done (**v0.1**): programs. `jlc`, the stage-0 jinx-lang compiler, turns `programs/*.jl` into `.jx` files; the build puts them in `/arcane/system/programs`. `run hello` loads the program into its own pages, runs it in ring 3 with syscalls on `int 0x4a` (print, print_int, exit), and gets back to jsh when it exits. A crashing program is stopped and arcane keeps going.

- **M5** done: jfs, the file system on disk. jinxed has its own ATA disk driver; `/arcane` lives on a second virtual disk and survives reboots. New jsh commands: `write`, `add`, `make`, `delete`, `move`, `disk`. Programs are loaded from the disk. With no usable disk, arcane boots on a RAM disk and says so. arcane-boot now loads up to 128 KiB of jinxed.
- **M6** done: jinx-lang compiles itself. `programs/jlc.jl` is the compiler written in jinx-lang (stage 1); it makes the same bytes as the Rust stage 0 and compiles itself to itself. The build starts from the committed seed `bootstrap/jlc.jx`. Inside arcane: `run jlc /arcane/system/source/hello.jl hi.jx`, then `run hi`. New syscalls for memory, files and program arguments; the language gains `bytes`, indexing, globals, constants and char literals. Security fixes from a review of jinxed: the direction flag, registers after a syscall, x87 state, freed memory, and jfs tables that lie.

- **M7** done: several programs at once. Each program is a task with its own address space and kernel stack; jinxed switches between them when one yields, sleeps or waits, and a 10 ms timer gives every program its turn, so a program that loops forever no longer freezes arcane. jsh: `run` waits for the program (Ctrl+C stops it), `go` starts it in the background, `tasks` lists what runs, `stop 3` ends task 3. Programs get `yield`, `sleep`, `time`, `spawn` and `wait`. New programs: `clock`, `spin`, `pair`.

- **M8** done: services, a stupidly simple systemd. A service is one text file in `/arcane/system/services`, named after it. hajime, the arcane init, starts the ones marked `start at boot`, restarts a crashed one after 1 s when it says `restart on crash` (and gives up after 5 crashes in a row), and keeps its output in `/arcane/system/logs/<name>.txt` (past 32 KiB it moves to `<name>.old.txt`). jsh: `services`, `start clock`, `stop clock`.

- **M9** done: sound. jinxed finds the AC'97 sound card on PCI and keeps it playing from the timer; every program that plays gets its own stream, and jinxed mixes them (up to 8 at once). Programs call `sound(samples, n)`. New programs: `beep [hz] [ms]`, `tune C E G C5`, `play <file.wav>` (try `run play chime.wav`). jsh: `volume`, `volume 50`. Ctrl+C on a program stops its sound at once.

- **M10** done: the desktop. On the Bochs/QEMU display adapter arcane boots into a 1280x800 desktop: wallpaper, icons, a taskbar with the arcane menu, the clock (from the CMOS) and the volume, and jyu in a window. The PS/2 mouse opens the menu, moves, raises, minimizes and closes windows. Programs open a window of their own with `window`, `draw` and `event`; try `go paint`. With no such adapter (`-vga cirrus`, or a real VGA card), arcane stays in 80x25 text. arcane-boot now loads up to 384 KiB of jinxed.

- **M11** done: arcane on real PCs, from a USB stick or Ventoy. The build also makes `build/arcane.iso`, which boots on UEFI PCs: arcane-boot for UEFI (`boot/efi`, `BOOTX64.EFI`) takes the screen at its own resolution (800x600 to 3840x2400) through GOP, loads the jfs files into RAM and starts jinxed as the BIOS arcane-boot does. The desktop fits any screen size. jinxed finds an xHCI USB controller and uses USB keyboards and mice, for PCs with no PS/2.

- **M12** done: the login screen and the installer. arcane started from its USB stick opens the installer (`docs/mockups/installer.html`): it puts arcane on a disk and makes the one account. An installed arcane asks for the password on the login screen (`docs/mockups/login.html`), or in jyu in text mode, before anything else runs. The red of arcane can be another colour: `accent 3a7bd5` in `/arcane/system/appearance.txt`. `jfetch` (also `neofetch` and `fastfetch`) shows the logo and the system in jyu.

- **M13** done: the settings window (`docs/mockups/settings.html`), from the arcane menu, the taskbar's "more" button or a taskbar launcher. Thirteen pages: appearance (accent colour and wallpaper: arcane's one, or a picture of yours), taskbar, display, sound, bluetooth, wi-fi, drivers, account, keyboard & mouse, date & time, power, services and about. Your own pictures can be the wallpaper: put a PNG, JPEG (baseline) or BMP in `/arcane/home/pictures` and pick it on the appearance page; the choice is kept in `/arcane/system/appearance.txt` (`wallpaper /arcane/home/pictures/sea.png`). The light theme, fonts, other resolutions, wi-fi and bluetooth are shown but come later.

  jinxed now lives at 1 MiB (it was at 64 KiB, below the 640 KiB of the PC's first memory): arcane-boot loads up to 3 MiB of it, room for the network and tabi.

- **M14** done: the network. jinxed drives the Intel e1000 card (QEMU's default, and many PCs) and has its own IPv4 stack: ARP, DHCP, ICMP, UDP, DNS and TCP. jsh: `net` shows the address. New programs: `run ping 10.0.2.2` and `run get http://host[:port]/path [file]`. Programs use the network with `connect`, `send`, `receive`, `close`, `ping` and `net_status`.

- **M15** done: HTTPS. jinxed has its own TLS 1.3 client (`jinxed/src/tls.rs`, RFC 8446) and the cryptography under it, written for arcane with no outside code: X25519, ChaCha20-Poly1305, AES-128-GCM, SHA-256/384/512, HKDF, RSA (PKCS#1 and PSS) and ECDSA (P-256, P-384) checks, all tested against the RFC and NIST vectors and against OpenSSL. Server certificates are checked (`jinxed/src/x509.rs`): the chain up to one of the 117 Mozilla roots jinxed carries (`jinxed/src/tls/roots.der`, from the Mozilla CA program, MPL-2.0 data), the dates, and the name. Roots of your own (a company CA, a test server) go in `/arcane/system/certs.pem`. `run get https://example.com/` works, over HTTP/1.1 now (chunked replies too). Programs use `connect_tls(host, port)` in place of `connect`; the rest is the same. Errors: "certificate not trusted", "certificate expired", "certificate is for another name", "secure connection failed".

![HTTPS from arcane (M15)](docs/m15-tls.png)

- **M16** done: **tabi**, the web browser (`run tabi`, or tabi in the arcane menu). Its engine (`tabi/`) is written from scratch for arcane: HTML, CSS (cascade, selectors, variables, calc), layout and painting, with no JavaScript and no cookies. It keeps Firefox's privacy defaults: HTTPS only (an http address is opened as https, a redirect to http is refused, there is never a plain connection), Mozilla's trusted certificates, Global Privacy Control (`Sec-GPC: 1`), query stripping (fbclid, gclid, utm_... never leave arcane), no Referer, and a Firefox user agent. Its ad blocker reads the lists of EasyList, EasyPrivacy and uBlock Origin (about 155000 rules; the shield turns it off for one site). Words typed in the address row search with DuckDuckGo or in your files; files that are not pages are saved in `/arcane/home/downloads`. tabi is the first arcane program in Rust (see below).

![tabi (M16)](docs/m16-tabi.png)

- **M17** done: **Linux programs**. jinxed runs programs built for Linux on x86_64, unchanged: `run ./hello` on a file made with `musl-gcc -static-pie hello.c -o hello`, or a Rust program with its std built for `x86_64-unknown-linux-musl`. arcane is still not Linux: jinxed reads the ELF file, gives the program the start Linux programs expect (arguments, environment, auxiliary vector) and answers its system calls (`syscall`) with arcane's files, clock and jyu. About 90 calls work: files and folders (arcane's tree is the Linux tree, plus `/dev/null`, `/dev/zero`, `/dev/urandom`, `/dev/tty`), memory (`mmap`, `munmap`, `mprotect`, `brk`; pages appear when first touched, at most 256 MiB per program then; 2 GiB since M18), time, keyboard lines typed in jyu (Ctrl+D ends them, Ctrl+C stops the program), SSE and thread data (FS) per program. A missing call answers `ENOSYS` and is noted once on the serial line. Linux programs get the rights of arcane programs (never the account file, no writes under `/arcane/system`). Not yet: threads, `fork`/`exec`, dynamic libraries, files shared through `mmap`, pipes and sockets. This is the first step to **jifox**, Firefox rebuilt for arcane: M18 brings threads, `fork`/`exec`, dynamic linking (`ld.so`) and more memory, M19 a Wayland compositor in the desktop with Unix sockets and `poll`/`epoll`, M20 jifox itself (privacy defaults, uBlock Origin). The test programs are in `tests/linux` (`tools/build-linux-tests.sh`).

![Linux programs in jyu (M17)](docs/m17-linux.png)

- **M18** done: **threads, processes, pipes, shared libraries, more memory** for Linux programs. Each Linux thread is a jinxed task (`clone`, `futex`, `set_tid_address`, `exit`/`exit_group`): pthreads, mutexes and condition variables work. `fork`, `vfork` and `posix_spawn` copy the program (its pages are shared until one side writes, since M39), `execve` starts another program in its place (arguments, environment, close-on-exec), `wait4`/`waitid` give exit codes and crashes (`SIGSEGV`), `kill` reaches the program's own processes. Pipes (`pipe`, `pipe2`, blocking or not, `poll`/`ppoll`, EOF and `EPIPE`). Dynamically linked programs load: jinxed maps their loader (`PT_INTERP`) next to them, and `/lib`, `/usr/lib` are `/arcane/system/lib`, where arcane ships musl's `libc.so` as `ld-musl-x86_64.so.1` (MIT, licence beside it); `dlopen` works. Memory past jinxed's first GiB now goes to programs (jinxed sees it through 2 MiB pages in the kernel half), so a program may hold up to 2 GiB. 63 tasks run at once (15 before). Next: M19 (a Wayland compositor in the desktop, Unix sockets, `epoll`), M20 jifox, then M21 (glibc programs, 32-bit programs, signals) and M22 (Vulkan and Proton, for Windows games: Proton, Wine, DXVK and vkd3d are free software, BSD, LGPL and zlib; games with kernel anti-cheat will not run, as on Linux).

![threads, fork, pipes and shared libraries (M18)](docs/m18-procs.png)

- **M19** done: **Wayland**. Linux programs open windows on arcane's desktop the way they do on Linux: with the real `libwayland-client`, talking to a compositor that lives in jinxed, at `/arcane/run/wayland-0` (`WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR` are set for them). arcane follows Wayland upstream instead of copying it: the compositor's tables (every interface, request, event and enum) are generated at build time from the official protocol files in `jinxed/protocols` (`wayland.xml`, `xdg-shell.xml`, `xdg-decoration`), and the programs and libraries come from Alpine Linux packages pinned in `tools/wayland.lock`. `tools/update-wayland.sh --latest` moves everything to the newest Wayland and protocols, regenerates the tables and runs the tests; versions are negotiated, so old and new clients both work. The compositor handles `wl_compositor`, `wl_shm` (pools in shared memory), `wl_seat` (keyboard with a US XKB keymap in a sealed memfd, pointer, wheel), `wl_output`, `xdg_wm_base` (toplevels with titles, configure, close), server-side decorations (arcane's title bars), frame callbacks at the desktop's rate; a client that breaks the protocol gets `wl_display.error` and is cut off. Under it, jinxed got what Wayland needs: Unix sockets (`socket`, `bind`, `listen`, `connect`, `accept4`, `socketpair`, `sendmsg`/`recvmsg` with file passing), `memfd_create` with `MAP_SHARED` and seals, `epoll`, `eventfd`, `timerfd`; every kernel object is freed when nothing holds it any more (no counts to get wrong). Shipped on the disk: `libwayland-client`, `libffi`, and two of weston's programs, `weston-simple-shm` and `weston-simple-damage` in `/arcane/system/wayland` (MIT, licences beside them). Not yet: popups and subsurfaces are accepted but not shown, only the left button, no GPU (`wl_drm`, `linux-dmabuf`), no XWayland. Next: M20 jifox.

![Wayland programs on arcane's desktop (M19)](docs/m19-wayland.png)

- **M20** done: **jifox**, Firefox on arcane. It is the real Firefox (161, from Alpine Linux v3.25, unchanged), not a fork: `tools/make-jifox.sh` unpacks the 94 packages pinned with their sha256 in `tools/jifox.lock` (`--latest` moves to Alpine's newest stable branch), makes the caches Alpine's install would (image loaders, MIME types, schemas, fonts) and puts the tree in `/arcane/linux`, the Linux side of arcane's files. `jifox` starts it on arcane's Wayland desktop, its profile in `/tmp/jifox` (forgotten at power off). Privacy is locked in by policy (`tools/jifox/policies.json`): no telemetry, studies, Pocket, accounts, sponsored tiles or suggestions, AI features off, HTTPS-only forced, strict tracking protection (cryptominers, fingerprinters, email trackers), third-party cookies partitioned and trackers' refused, Global Privacy Control, no prefetching, DuckDuckGo by default; uBlock Origin 1.77.4 is installed and cannot be removed. Everything else is jinxed answering Linux as Linux does: files mapped a page at a time (libxul is 160 MiB), jfs 2 (8192 entries, 255-byte paths, shared extents), IPv4 sockets for Linux programs, Wayland subsurfaces and popups (menus, tabs), Unix message sockets, `EPOLLET`, `madvise`, `close_range`, `tkill`, and **signals** for faults (`rt_sigaction`, `rt_sigprocmask`, `sigaltstack`, `rt_sigreturn`): Firefox's JavaScript engine runs WebAssembly with traps it catches, so without them every tab died. A thread waiting in `epoll_wait` now hears of a file added to its list meanwhile (GTK's icon loaders waited 60 s for it), and the disk keeps the sectors it read lately. Crashes of Linux programs are logged on the serial line with the file and offset. Not yet: Firefox's own sandbox (it needs Linux namespaces and seccomp; jinxed keeps programs apart, and Firefox shows its warning bar), no GPU (software rendering), `kill` ends a program even if it catches the signal, no `inotify` or symbolic links, one icon GTK fails to load at start; in QEMU without KVM the first page takes minutes. Next: M21 (glibc programs, 32-bit programs, signals sent between programs), M22 (Vulkan, Proton).

- **M21** done: **signals between programs, glibc, 32-bit programs**. Linux programs signal one another as on Linux: `kill`, `tkill`, `tgkill` reach their handlers (masks, `rt_sigsuspend`, `rt_sigpending`, `rt_sigtimedwait`), SIGCHLD when a child ends, SIGALRM (`alarm`, `setitimer`), SIGPIPE on a broken pipe, SIGSTOP and SIGCONT, and Ctrl+C is SIGINT for a program that catches it (a second Ctrl+C within 2 s stops it). A call waiting when a signal comes returns `EINTR`, or starts again for a handler with `SA_RESTART`; a program ended by a signal shows "killed by signal N". Programs built against **glibc**, as most Linux programs are, run unchanged: `clone3` and `mincore` were what was missing, and Ubuntu's own bash runs scripts with pipes, `$(...)`, `ls`, `grep`, traps and subshells. **i386 programs** (32-bit, `gcc -m32`, position-independent) run beside x86_64 ones, statically linked or with the i386 glibc (`/lib/ld-linux.so.2`, `/lib32/libc.so.6`): jinxed runs them in compatibility mode with all their memory below 4 GiB, takes their calls through `int 0x80` (about 170 calls: those with x86_64's arguments go straight through, the others, such as `stat64`, `_llseek`, `mmap2`, `socketcall`, 32-bit times and `iovec`s, are translated), gives each thread its data segment (`set_thread_area`, kept across switches) and builds i386 signal frames. A 64-bit program using the i386 gate, or 32-bit code using `syscall`, is ended. Not yet: file passing for i386 sockets, i386 `select`, fixed-address 32-bit programs. Next: M22 (Vulkan, then Proton and Wine for Windows games).

- **M22** done: **Vulkan**. Linux programs draw with Vulkan on arcane's Wayland desktop through Mesa's lavapipe (Vulkan on the CPU, with LLVM): `tools/make-vulkan.sh` builds the Vulkan loader, lavapipe and vulkan-tools from Alpine packages pinned in `tools/vulkan.lock`. `vulkaninfo` finds the llvmpipe device with `VK_KHR_wayland_surface`, and `vkcube --wsi wayland` turns in a window. No kernel change was needed: what Firefox needed was enough. Symbolic links came with it (jfs links, `mkjfs --links`, followed by jinxed's Linux layer as Linux does), and the Linux layout now matches Linux's (programs at `0x5555_5555_4000`, `mmap` below the loader, the stack at the top). Not yet: a real GPU (no driver for one; lavapipe is slow in QEMU without KVM).

- **M23** done: **Windows programs, through Wine**. Wine 11 (64-bit, from Alpine, `tools/make-wine.sh` and `tools/wine.lock`, with a prefix made at build time) runs Windows programs on arcane: a console program prints, writes and reads `C:\`, and a program with a window (`tests/windows/window.c`) paints it on arcane's desktop through Wine's Wayland driver. jinxed got what Wine needs: socket names seen in their folder (`stat`, `unlink`), memory mapped write-only, 1024 files per program, 256 pipes and 128 Unix sockets for all, copy-on-write private mappings of memfds (Wine's session memory), `select` and `pselect6`, owner-only file modes, and `wp_viewporter` in the compositor; jyu turns the cursor moves of Wine's console into spaces. A security review closed a kernel panic through many copies of one epoll list and a way to take over the compositor's socket with a link. Not yet: Wine's desktop needs more than Wine's 10 s to start in QEMU without KVM (the test starts it first), Wine draws its own title bar inside arcane's, no sound, no Direct3D (DXVK needs Vulkan, next), 32-bit Windows programs.

![a Windows program on arcane (M23)](docs/m23-wine-window.png)

- **M24** done: **Direct3D 11, through DXVK**. DXVK 3.1.1 (from Alpine, pinned with its checksum in `tools/dxvk.lock`) turns Direct3D 9 to 11 into Vulkan, and Mesa's lavapipe draws it on the CPU, in Wine on arcane. `tests/windows/d3d.c` compiles two HLSL shaders with Wine's d3dcompiler and draws a turning triangle in a window on arcane's desktop. A program jsh waits for (`run`) may bring one late window in front, once, while the terminal has the focus (Wine's windows come late); other late windows still open behind. Found on the way: DXVK 3.1 on lavapipe does not show a frame that is only cleared, with no draw, on Linux as on arcane; programs that draw are not affected. Not yet: Proton (Steam's Wine), Direct3D 12 (vkd3d-proton), 32-bit Windows programs, a real graphics card (all drawing is on the CPU, too slow for games).

![Direct3D 11 on arcane (M24)](docs/m24-d3d11.png)

- **M25** done: **SATA and NVMe disks**. Most PCs have no IDE disk: jinxed now drives a SATA disk behind an AHCI controller and an NVMe disk, both polled, with a time limit on every wait (many sectors in one command since M38). It looks for them in that order (NVMe, then SATA, up to four, then IDE): the installer puts arcane on the first one, and arcane starts from whichever disk holds it. A disk that lets a command run past its time limit is no longer used; `tools/test-boot.sh` installs on each in QEMU, starts from it and finds a file written at the previous start. Settings › Drivers names the disk's driver. Not yet: NVMe disks whose blocks are 4 KiB or carry metadata (most come with plain 512-byte blocks), disks past 2 TiB (the first 2 TiB are used).

![The installer on an NVMe disk (M25)](docs/m25-nvme.png)

- **M26** done: **the installer's disk is chosen**. The disk step lists every disk jinxed found (up to four: NVMe, SATA, IDE) with its size and model; Up, Down, Tab or a click choose one, the first is chosen at the start, and a disk too small cannot be chosen to go on. The boot test puts an NVMe disk and a SATA disk in QEMU, chooses the SATA one, and checks that the NVMe disk is left as it was.

![Choosing the disk in the installer (M26)](docs/m26-disk-choice.png)

- **M27** done: **USB hubs**. A keyboard or a mouse behind a hub (a USB 2 hub, the USB 2 half of a USB 3 hub, or the hub inside a keyboard) works, up to five hubs deep. jinxed powers and resets the hub's ports at boot, gives each device its route, and a low or full speed device behind a high-speed hub talks through that hub's transaction translator. A device plugged into a hub after boot is not seen yet. The boot test puts the keyboard behind a hub and the mouse behind a second hub on that one, types and clicks.

![The menu opened by a mouse behind two hubs (M27)](docs/m27-usb-hub.png)

- **M28** done: **more network cards**. Besides the e1000, jinxed drives Intel's e1000e family (82574, and the I217, I218 and I219 of most PCs with an Intel port since 2013), the igb family (82575, 82576, 82580, I350, I210, and the I211 of many desktop boards) and virtio-net, the card of virtual machines (QEMU, KVM, VirtualBox). `net` and the settings' drivers page say which one is used. The boot tests run each card on QEMU's network: an address from DHCP, a ping and a file from the host. Realtek cards and Intel's I225 and I226 are not driven yet.

![jsh on the igb card (M28)](docs/m28-igb.png)

- **M29** done: **USB disks**. USB sticks and disks (mass storage, bulk-only transport, SCSI commands, 512-byte sectors) are disks like the others, named usb0 and usb1: arcane's files can be on one, and the installer puts arcane on one, so arcane can run installed from a USB disk. The installer no longer offers the stick arcane was started from (it holds arcane's ISO). While a USB disk is read, the keyboard and mouse keep working. The boot test starts arcane from its USB stick with a blank USB disk plugged in too, checks that only the disk is offered, installs, then starts arcane from the USB disk twice and finds the file written there.

![The installer offers the USB disk, not the stick it started from (M29)](docs/m29-usb-install.png)

- **M30** done: **USB keyboards and mice plugged in after boot**. When a port of the PC changes, jinxed takes what was plugged in (a keyboard, a mouse, or a hub with them) and lets go of what was taken out: its keys are released, the controller forgets it and its memory is given back. USB disks are still only taken at boot. The boot test starts with nothing plugged in, plugs in a keyboard that types, takes it out, plugs in another that types, then a mouse that opens the menu. Next: M31.

![Typed and clicked with a keyboard and a mouse plugged in after boot (M30)](docs/m30-usb-hotplug.png)

- **M31** done: **USB hubs after boot**. A hub tells jinxed which of its ports changed on its status change endpoint; jinxed then takes what was plugged into that port (a keyboard, a mouse, or another hub with them) and lets go of what was taken out, with everything behind it. A device that keeps failing on a hub's port is looked at less and less often, and a hub that stops answering is no longer watched. The boot test starts with only a hub, plugs a keyboard into it that types, takes it out, plugs in another that types, then a mouse that opens the menu. Next: M32.

![Typed and clicked with a keyboard and a mouse plugged into a hub after boot (M31)](docs/m31-usb-hub-hotplug.png)

- **M32** done: **USB sticks plugged in after boot**. A USB stick or disk plugged in after boot is taken like the ones there at boot, and its files appear, read only, in `/arcane/usb/usb0` (then `usb1`, ...: a name is never given twice, so a file opened on a stick taken out is never found on the next one): FAT16 and FAT32 (what sticks come with), on the whole stick or in a partition of an MBR or GPT table, with long names, matched without case (`jinxed/src/fat.rs`, from scratch). jsh, arcane programs and Linux programs see them; writing there is refused. Taken out, the stick's files are gone; a stick plugged in where another was is never taken for it (each disk gets its own number), so files that were on a disk taken out are never written to the next one. The FAT tests read images made by the real `mkfs.fat` and mtools (`tools/make-fat-fixtures.sh`), and damaged ones: chains that loop or point outside, partitions past the end. A stick cannot stop arcane for long: a look at one that takes more than about 5 s fails, a folder is read up to FAT's own limit (2 MiB), a file read a piece at a time goes on where it stopped, and a stick that plugs itself in again and again backs off. The boot test plugs a FAT32 stick in after boot, lists it, reads a file, fails to write one, takes it out, and plugs it in again as usb1. Not yet: writing to a stick, exFAT (sticks over 32 GiB), NTFS. Next: M33.

![A FAT32 stick plugged in after boot, read in jsh (M32)](docs/m32-usb-stick.png)

- **M33** done: **writing to USB sticks**. Files on a FAT16 or FAT32 stick in `/arcane/usb` can now be made, replaced, added to, changed in place, renamed and moved (on the same stick), and deleted, and folders made and deleted, from jsh (`write`, `add`, `make`, `move`, `delete`), arcane programs and Linux programs (`jinxed/src/fat/write.rs`). Names are written as Windows and Linux write them: an 8.3 name when the name is one (small letters kept), else a long name with a unique `NAME~1.EXT` short one. Both FATs are kept the same, and each change writes the data first, then the FAT, then the folder entry, and frees what is no longer used last: a stick taken out in the middle loses at worst some free space, never another file's data. A full stick, a full FAT16 root folder, a name FAT cannot hold, a folder moved into itself, a non-empty folder deleted: each is an error, and nothing is half done. Files and folders get the date and time of arcane's clock. A move between a stick and jfs is refused (no copy yet in jsh; Linux programs are told it is another disk, as Linux tells them). Changes are flushed out of the stick's cache after each one, and a stick whose entries point outside its volume, at its root, or at free clusters is refused rather than written. The FAT tests check every change with the real `fsck.fat` and `mtype` when they are there, fill sticks to the last cluster, and make writes fail after each sector to check that what was there is still there. The boot test writes, adds to, moves and deletes files on a stick in jsh, and `fsck.fat` and mtools check the stick after. Not yet: exFAT, NTFS. Next: M34.

![Writing to a FAT32 stick in jsh (M33)](docs/m33-usb-stick-write.png)

- **M34** done: **jsh used like Linux or Windows**. jsh takes the names Linux and Windows give their commands, with their options: `pwd`, `cp [-r]`, `mv`, `rm [-r] [-f]`, `mkdir [-p]`, `rmdir`, `touch`, `echo text > file` (and `>>`), `ps`, `kill`, `df`, `uname`, and `dir`, `type`, `copy`, `xcopy`, `del`, `erase`, `md`, `rd [/s]`, `ren`, `cls`, `tasklist`, `taskkill /pid`, `ver`; and arcane's own `copy`, `rename`, `echo`, `touch`. Names with spaces go in quotes (`cat "summer 2026.txt"`), and `\` works as `/` (`dir pics\trip`). Files and whole folders are copied, and moved, between arcane's disk and USB sticks (or two sticks): a move between disks is a copy, then the original deleted, as Linux does. A folder is copied or deleted one level at a time with a short list of names, so a deep tree costs no more memory than a flat one. arcane's own folders (`/`, `/arcane`, `/arcane/home`, ...) are never deleted with all they hold, the account file is never copied, and a folder is never copied or moved into itself. The boot test copies a file onto a stick and a folder off it, reads it back with `dir` and `type`, moves a file onto the stick and deletes a folder with `rm -r`; mtools reads what was copied. A security review closed a way to copy `/` (and with it the account file) onto a stick and to wipe arcane's disk with `mv /`, rm deleting other names than meant through quotes glued to text, words past the 16th dropped without a word, a stick's names compared by case (a file copied onto itself), and a stick folder pointing back at the root or at a folder above it: jsh now refuses such lines, a copy or delete stops after a million names, and such a stick is broken, not followed. Next: M35.

![Linux and Windows commands in jsh, copying between a stick and the disk (M34)](docs/m34-linux-windows-commands.png)

- **M35** done: **pipes, redirections, wildcards and text tools in jsh**. A command line works as in Linux's and Windows' shells: `a | b` gives what `a` shows to `b`, `> file` and `>> file` write or add a command's output, `< file` gives a file as its input, `a && b` runs `b` if `a` went well, `a || b` if it did not, and `a ; b` (or Windows' `a & b`) one after the other; quotes keep all of these as text. What goes wrong is said on the screen, never into a pipe or a file, and a line that is not clear (`ls |`, `> f`, two `>`) runs nothing. `*` and `?` stand for the names that fit (`rm *.log`, `cp pics/*.jpg /arcane/usb/usb0`, `del pics\*.tmp`), in order, without names starting with `.` (unless asked) and never the account file. New text tools, with their Linux and Windows names and options: `search` (`grep -i -v -n -c`, `findstr /i /v /n /c`, Windows' `find "text"`), `first` and `last` (`head`, `tail`, `-n N`), `count` (`wc -l -w -c`), `sort` (`-r -n -u -f`, `/r`), `unique` (`uniq -c`) and `find [folder] -name pattern -type f|d`; `cat` and `ls` take several names, and `ls` gives one name a line into a pipe, as on Linux. Tasks, services, the network and jfetch go through pipes too (`tasks | grep clock`). A pipe holds 256 KiB and `sort` 16384 lines (more is cut, and said); text is read a piece at a time otherwise, so `grep` and `wc` read files of any size. The boot test counts words through a pipe, finds names on a stick, runs `&&`, `||` and `;`, and sorts a file written with `>` and read with `<`. A security review closed a way for a stick to make `rm *` delete files outside the folder (a name holding `\..\`, now never given by `*`), a file said to be larger than its stick that would keep arcane reading for hours (now refused as broken), and `ls` showing that the account file is there. Next: M36.

![Pipes, redirections and text tools in jsh (M35)](docs/m35-pipes-and-text-tools.png)

- **M36** done: **variables and the small things a shell does**. `NAME=value`, `export NAME="a b"` and Windows' `set NAME=value` keep a variable (`set NAME=` and `unset NAME` take it away; `set`, `env` and `printenv` list them), and `$NAME`, `${NAME}` and `%NAME%` put it in a line, never inside '...'. jsh's own are there too: `$HOME` and `%USERPROFILE%`, `$USER` and `%USERNAME%` (the account's name, nothing else of the account file), `$PWD` and `%CD%`, `$OLDPWD`, `$PATH`, `$HOSTNAME` and `%COMPUTERNAME%`, and `$?` and `%ERRORLEVEL%` (0 if the last line went well). `~` is `/arcane/home`, `!!` is the line before (shown, then run), `cd -` goes back. New commands: `whoami` (`logname`), `hostname`, `date` and `time` (Windows' `date /t`, `time /t`). A value can never hold `|`, `&`, `;`, `<`, `>`, `\` or a quote, and a folder name holding one (from a stick) is never put in a line: a variable is text, never a command. The boot test sets variables both ways, uses `~`, `cd -`, `$?`, `!!`, `date` and `whoami`. A security review closed a way for a folder named with a space (`x ..`, from a stick) to make `rm -r $OLDPWD` delete the folder above it (a path with a space, `*` or `?` must now be in "..."), `!!` running a line's variables unexpanded, and `printenv` and `export NAME` being unknown; `ls` no longer shows the account file's name inside `/arcane/system`. Next: M37.

![Variables, cd - and !! in jsh (M36)](docs/m36-variables.png)

- **M37** done: **programs' output through pipes and files**. What a program shows can go into a pipe or a file like any command's: `run count | wc -w`, `run hello > h.txt`, `run hello | grep arcane`. jsh waits for the program, keeps what it writes (up to 256 KiB; more is left out, and said), and gives it on. Only the program the line started is kept, never another one, and a program that writes nothing gives an empty pipe. Linux programs read from `|` and `<` instead of the keys (M44), `run sort < names.txt`; arcane's own have no such input. `go` (which leaves the program running) refuses `|` and `>` for what it shows: both are said, nothing runs. The boot test counts a program's words through a pipe and searches a file a program wrote.

![A program's output through a pipe and into a file (M37)](docs/m37-program-output.png)

- **M38** done: **faster and safer disks**. SATA and NVMe move many sectors in one command, and a cache keeps the sectors read lately: on QEMU, reading a file in 64 KiB pieces went from 9 to about 500 MB/s on SATA and from about 6 to 337 MB/s on NVMe (IDE: 4 to 8). A file's content is on the disk before the table names it, so a replaced file is the old one or the new one after a power cut, never a mix; renaming over a file is one change of the table; `fsync` and `sync` really reach the disk, and what is only added to files is synced after a second. A copy on arcane's disk shares the sectors of the first one until one of them changes. Copies to and from sticks go 64 KiB at a time, let the desktop go on, and stop with Ctrl+C. A `mv` to another disk deletes the original only once the copy is on the disk, and not if a program changed it meanwhile.

- **M39** done: **the kernel under load**. Keys, mouse and windows are served before busy programs (with 16 of them, a key is answered in 10 ms, not 110). `fork` shares the memory and copies a page only when one side writes to it, `MAP_SHARED` memory and futexes work between programs, and a file deleted while a program has it open stays for that program. Memory in a row is put together again from freed pages, so programs and windows keep starting after days of use.

- **M40** done: **network, clock, power and lock**. TCP sends and receives with larger windows and recovers from lost packets: 20 MB over QEMU's e1000 went from about 3.3 s to 0.4 s. The address is renewed before its lease ends. The clock is set from the network (SNTP; the settings turn it off, `/arcane/system/clock.txt` keeps the choice). Shut down and restart go through ACPI and sync the disk first. Super+L, or lock in the menu, locks the screen until the password is given, while programs go on behind it.

- **M41** done: **files, the file manager** (`apps/files`), and the clipboard. It opens from the menu, the taskbar and the menu's places: open, new folder, rename, copy, cut, paste, delete, on arcane's disk and on sticks, with what a text starts like. arcane's own folders, and a stick as a whole, are never deleted nor moved. Text goes between windows with Ctrl+C, X and V; in jyu, choose with the mouse, then Ctrl+Shift+C and Ctrl+Shift+V. Print Screen saves the screen in `/arcane/home/pictures`, Alt+Tab goes from window to window. The windows of `apps/` are made with `jui/`: buttons, lists, fields, text.

![files, the file manager (M41)](docs/m41-files.png)

- **M42** done: **edit and view**. `edit` (menu, taskbar, or `go edit notes.txt`) is a text editor: undo and redo, words wrapped, text chosen with Shift or the mouse, find, open, save and save as, up to 2 MiB. What is not saved is kept beside the file (`notes.txt.unsaved`) every 5 seconds and when the window closes, and offered the next time. `view` shows PNG, JPEG and BMP pictures: fit, zoom, turn, the next one in the folder, and photos the right way up. files opens texts and pictures with them.

![edit, the text editor (M42)](docs/m42-edit.png)

![view, the picture viewer (M42)](docs/m42-view.png)

- **M43** done: **sound on today's PCs**: Intel's HD Audio, which nearly every PC since 2005 has, next to the AC'97. jinxed finds the codec's way to the speakers or the headphones by itself, and moves the sound to the headphones when they are plugged in. Not yet: sound over HDMI or SPDIF, the microphone, and laptops that need a sound DSP or their amplifier switched on another way. Tested in QEMU only.

- **M44** done: **windows fill the screen**: the middle button of the title bar, or two clicks on it, and again to come back. jyu, edit, view, files, tabi and Linux programs (Firefox) follow. jyu then shows up to 240 columns and 67 rows, and tells Linux programs its new size (`SIGWINCH`).

![jyu over the whole screen (M44)](docs/m44-full.png)

- **M45** done: **exFAT sticks**, what sticks and memory cards over 32 GiB come with (`jinxed/src/fat/exfat.rs`, from scratch): on the whole stick, or in an MBR or GPT partition, read and written like FAT ones in `/arcane/usb`, with names in any alphabet, their capitals taken from the stick's own table. A change marks the stick dirty while it goes on, as Windows and Linux do, writes the data first, and frees what is no longer used last. The tests read images made by the real `mkfs.exfat` and exfat-fuse (`tools/make-exfat-fixtures.sh`), have `fsck.exfat` check what jinxed writes, cut every change after each sector and each step, damage the images in 3,000 ways, and use a stick of 1 TiB. A security review of M42 to M44 found no hole; what it found is mended: edit could write over unsaved text kept by another window or an earlier time, `rm -r` of the folder where deleted open files are kept went round and round, a Linux window that did not take the exact size asked lost its buttons, and a maximized one stood still when memory was short. Not yet: files over 4 GiB (they are listed, moved and deleted, not read), a check or repair of a stick, NTFS.

![An exFAT stick read and written in jsh (M45)](docs/m45-exfat.png)

- **M46** done: **accents in jyu**: the letters of western Europe (`jinxed/src/latin.rs`, those of Windows-1252: é è ê ç à ñ ü œ € and so on) are typed, shown, copied, completed with Tab and given to and taken from programs, in jyu's window, in text mode on UEFI, and in the PC's own text mode (its font has most of them; the others show without their accent). On the French, German and Spanish keyboards `^`, `¨`, `´` and `` ` `` go on the letter typed next (a space gives the accent alone), and Caps Lock gives `É` and `Ç`. Names and texts in other alphabets are kept as they are, and show as `?`. `ls` no longer cuts a name at the end of a row. Not done: accents in the password.

![Accents typed on a French keyboard in jsh (M46)](docs/m46-accents.png)

- **M47** done: **updating arcane without losing files**. When the disk chosen in the installer already has an arcane, the disk step offers to update it, and that is the choice made at the start: no account to make, `/arcane/home`, the account, the settings, the services and the programs the user added stay. arcane's own files are replaced one by one, each written whole beside the old one first, then arcane-boot and jinxed. A service the user deleted does not come back, and a file or a link of the user's where arcane has a folder stays. An update stopped halfway (power cut) can be done again from the stick. It does not start if the disk has too little room, or a jfs of the first version (a power cut could lose its table). Space, or a click on the line, chooses to erase the disk instead, as before.

![The installer offers to update the arcane on the disk (M47)](docs/m47-update.png)

- **M48** done: **the internet over USB**. A phone that shares its connection over the cable (RNDIS, as most Android phones speak, or NCM, as newer ones do) and USB Ethernet adapters (CDC ECM or NCM, which Realtek's RTL8152 and RTL8153 also speak) take the network card's place as soon as they are plugged in, and it comes back when they are taken out (`jinxed/src/usb/net.rs`, `jinxed/src/xhci/net.rs`). Not tried on real devices yet: QEMU has one that speaks RNDIS and ECM, and NCM is only checked by the unit tests; an iPhone needs Apple's own way, and is not known.

![arcane on the network of a USB device (M48)](docs/m48-usb-net.png)

- **M49** done: **Realtek's network cards** (`jinxed/src/r8169.rs`): the RTL8111, 8168 and 8169 of most PCs with no Intel port, and the 100 megabit 810x. The rings and frames are tried in QEMU on its RTL8139C+, which takes the same descriptors; what only the gigabit chips have (their start, the PHY) follows what Linux does and has not been tried on a real card yet. The RTL8125 (2.5 gigabit) is not known.

![The drivers page with a Realtek card (M49)](docs/m49-realtek.png)

- **M50** done: **262,144 files** on a disk (8192 before), the first step towards Flatpak, whose runtimes have tens of thousands. The format is the same: only the table may be larger, up to 32 MiB, and jinxed's memory for it follows the disk's size (45 MiB for a disk of 4 GiB or more) instead of keeping 255 bytes for each path. Nothing looks at every file any more to write, move or delete one. On the test machine, 250,000 files are mounted in 0.4 s and one is found in 1.5 µs. The installer's update gives the disk of an older arcane the larger table (`Volume::grow`), last of all; the older arcane can then no longer read that disk.

![120,000 files on arcane's disk (M50)](docs/m50-many-files.png)

- **M51** done: **flat**, which installs Flatpak applications (`apps/flat`, from scratch, in Rust). `run flat find TEXT` looks for one on Flathub, `run flat install org.xfce.mousepad` downloads it with the runtime it needs into `/arcane/flat` (again: its newer version), `run flat list`, `run flat remove ID` (and the runtimes nothing needs any more). It reads OSTree's repositories: GVariant, the signed summary, commits and folders, static deltas (xz), and files by themselves. Flathub's keys come with arcane, in its own file `/arcane/system/flathub.flatpakrepo` (another repository's file can take its place); a signature that is not good stops everything, every file is checked by its SHA-256 before it is written, and an older version than the one installed is refused. What is cut half way never passes for installed, and the version before stays until the new one is whole. In QEMU without KVM, mousepad and its runtime (283 MB, 16,685 files) take 4 minutes. Not installed: translations, graphics drivers and other extensions; no branch but `stable`; no file over 100 MiB. Also mended: a key typed while jinxed starts no longer leaves the keyboard dead in text mode.

![an application and its runtime from Flathub (M51)](docs/m51-flat.png)

- **M52** done: **Flatpak applications run**. `run flat run mousepad notes.txt` starts an installed application, by its name or the last part of it. jinxed keeps it apart (`jinxed/src/linux/view.rs`): its own files are `/app`, its runtime `/usr`, neither of which it can change, the rest is a folder of its own (`/arcane/flat/data/ID`); of the user's files it sees what its metadata asks for (`filesystems`) and the files named on the line, and it has no network unless it asks. flat answers on its message bus (D-Bus, from scratch, `apps/flat/src/bus.rs`) as `xdg-desktop-portal` does: the settings (dark, arcane's accent colour), links and files. The user answers in the window of **choose**, which names the application: a link is opened by tabi if they say so, and a file (theirs, never arcane's own) is seen by the application once they chose it. The application cannot stop flat, choose or any arcane program. jinxed gains **inotify**, **signalfd**, `#!` scripts for Linux programs and KDE's decoration protocol, so GTK draws no second title bar; a program's dialog comes in front of its window. A Linux program that arcane's own programs start reads the keyboard too. An Enter or a click in the first 0.7 s of a window that comes up next to such an application is not an answer. A plain name after `run` is now always arcane's own program first; one of the same name in the current folder is `run ./NAME`. Tried from Flathub: mousepad (GTK 3) opens, edits and saves; GNOME Calculator (GTK 4) calculates; without KVM they take up to a minute to appear. An application that asks for all of the home folder can change what the user keeps there, programs too: `flat` runs it as Flatpak does. Not there: X11-only applications, graphics drivers (OpenGL is on the CPU, if the runtime has it), translations, notifications, printing; an application that draws its own title bar has arcane's as well; `flat remove` keeps the application's own folder.

![mousepad, from Flathub, opens a file on arcane (M52)](docs/m52-mousepad.png)

![GNOME Calculator, from Flathub, on arcane (M52)](docs/m52-calculator.png)

![jifox: Firefox on arcane's desktop (M20)](docs/m20-jifox.png)

- **kumi**, the boot menu of arcane-boot (`docs/mockups/kumi.html`): arcane, arcane in text mode, in safe mode, a disk check, the firmware's settings (UEFI), reboot, power off (UEFI). See below.

![kumi on UEFI](docs/kumi-uefi.png)

![programs (M4)](docs/m4-programs.png)

![files on disk (M5)](docs/m5-files.png)

![jlc compiling itself inside arcane (M6)](docs/m6-selfhost.png)

![several programs at once (M7)](docs/m7-tasks.png)

![services (M8)](docs/m8-services.png)

![sound (M9)](docs/m9-sound.png)

![the desktop (M10)](docs/m10-desktop.png)

![paint in a window (M10)](docs/m10-paint.png)

![the desktop at 1920x1080 on UEFI (M11)](docs/m11-uefi-1080p.png)

![the installer (M12)](docs/m12-installer.png)

![the login screen (M12)](docs/m12-login.png)

![jfetch in the accent colour (M12)](docs/m12-jfetch.png)

![settings: appearance (M13)](docs/m13-settings.png)

![your own picture as the wallpaper (M13)](docs/m13-wallpaper.png)

![the network: net, ping and get (M14)](docs/m14-network.png)

## kumi, the boot menu

arcane-boot shows kumi before it loads jinxed: on UEFI on the firmware's screen (any size from 800x600; the picture, a dithered arcane logo in cables made by `tools/make-kumi.js` into `boot/efi/assets`, is left out when the screen has no room for it), on BIOS in 80x25 text with the 16 VGA colours. Up and Down choose, Enter starts; "arcane boots in 5 s" counts down and any key stops it.

- **arcane**: as always.
- **arcane (text mode)**: no desktop, jyu in 80x25 text (on UEFI, its cells fill the screen).
- **arcane (safe mode)**: hajime starts no service at boot.
- **check the disk**: every file of jfs is read back (`check: 61 files, 22 folders, 11812 KiB read: all readable`), then arcane starts.
- **UEFI firmware settings** (UEFI only, when the firmware can): sets `OsIndications` and restarts into them.
- **reboot**, and **power off** (UEFI only).

arcane-boot hands the choice to jinxed in the boot info (`KUMI`, then the option: `jinxed/src/bootinfo.rs`) and says it on COM1 (`kumi: arcane (text mode)`). On UEFI, `\ARCANE\KUMI.TXT` next to `JINXED.BIN` may change the default entry and the countdown (`default safe`, `wait 3`; `wait 0` starts at once); on BIOS they are constants in `boot/stage2.asm`.

![kumi on BIOS](docs/kumi-bios.png)

## Services

**hajime** (始め, "beginning"), the arcane init, runs the services. It lives in jinxed (`jinxed/src/hajime.rs`) and writes its boot lines as `hajime: clock started at boot (task 1)`.

```
# /arcane/system/services/clock.txt
run clock 3600
start at boot
restart on crash
```

`run` names the program and its arguments, as you would type them after `run` in jsh; the program comes from `/arcane/system/programs` (or a full path). The two other lines are optional. Blank lines and lines starting with `#` are notes. Each line hajime writes in the log starts with the time since boot: `[12 s] started as task 3`.

## jfs (the arcane file system)

512-byte sectors. Sector 0 is a text superblock; the file table follows it, one line per entry, in plain text; file data comes after the table, each file in whole sectors one after another.

```
jfs 2
sectors 32768
table 1 256
```
```
folder /arcane
folder /arcane/home
file 257 60 /arcane/home/notes.txt
file 258 271 /arcane/home/welcome.txt
```

The superblock says how many sectors the table has: `mkjfs` sizes it from the files (with room to spare), and a disk made in arcane gets 1/128 of the disk (80 to 65,535 sectors). No line crosses a sector: each table sector holds whole lines, then zero bytes, so changing a file rewrites one sector of the table (two when its line moves to a sector with more room). Limits: 262,144 files and folders (8 for each table sector on a disk under 4 GiB, and at least 8192 from a table of 240 sectors), paths of 255 bytes, names of 1-255 bytes of any printable characters but `/` (spaces and accents included; jyu shows a letter its font does not have as `?`); up to 4 GiB per file. A folder lists its things in name order.

A write never overwrites live data: the new content goes to free sectors, then the table is written. No journal yet. Two files may share their sectors: `mkjfs` stores a content once, so a library and its other names (`libfoo.so.1` for `libfoo.so.1.2.3`; links are followed, there are no links in jfs) take its room once. Deleting one keeps the sectors of the other, and a shared file gets sectors of its own before it is changed in place.

`jfs/` is shared by jinxed and `mkjfs`, the host tool that builds the disk from `root/` (`mkjfs [--sectors N] [--free MIB] [--table N] out.img folder`). In memory, jinxed keeps the table (up to 45 MiB, as large as the disk needs) sorted by path, in frames it takes at boot: a lookup is a binary search. Disks of jfs version 1 (a table of 80 sectors rewritten whole, 256 entries, paths of 128 bytes) still work and stay version 1. To start your disk again from scratch, delete `build/my-disk.img`.

## jinx-lang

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

Types: `int` (64-bit), `bool`, `text`, `bytes`. Functions, `let` / `let mut`, `if` / `else`, `while`, `return`, arithmetic and comparisons, `&&` / `||` / `!`, `const N: int = 5;`, globals (`var total: int;`), char literals (`'a'`, `'\n'`), indexing (`t[i]` reads a byte, `b[i] = v;` writes one; out of range ends the program with code 101). Built-ins: `print`, `print_int`, `exit`, `len`, `alloc`, `get_int`, `set_int`, `print_bytes`, `to_text`, `file_size`, `read_file`, `write_file` (-1 under `/arcane/system`, which only jsh changes), `args`, and for tasks `yield()`, `sleep(ms)`, `time()` (ms since boot), `spawn(program, args)` (the new task's number, or -1) and `wait(task)` (its exit code; -2 if it crashed or was stopped; -1 if there is no such task, or it is not the caller's), and for sound `sound(samples, n)`: plays the first `n` bytes of `samples` (8 bits each, 128 is silence, one channel, 16 000 a second), waiting while jinxed already holds half a second of it; -1 if there is no sound card. For windows: `window(w, h, title)` opens the program's one window (120 to 1200 wide, 16 to 720 high, made smaller if the screen holds less; 0, or -1 in text mode, for a second window, a bad size, a title starting with `jyu`, or 6 programs already in windows; it takes the keys only if jsh started the program less than 3 s before, otherwise it opens behind, and Ctrl+C always goes to jsh); `draw(pixels)` fills it from `w*h*4` bytes (blue, green, red, unused for each pixel; -1 if shorter or no window); `event()` never waits and gives 0 when nothing happened, `1*2^32 + key`, `2*2^32 + x*2^16 + y` for a click, `4*2^32 + x*2^16 + y` while dragging with the button down, `3*2^32` when the window was closed (it is gone then), `5*2^32 + n` for the wheel (`n` a 32-bit signed count, positive down), `6*2^32 + x*2^16 + y` when the button goes up (16-bit signed x and y: it may be outside), and `7*2^32 + x*2^16 + y` when the pointer moves over the window with no button down. Keys are characters, 8 Backspace, 9 Tab, 10 Enter, 27 Escape, 127 Delete, and from 256: Up, Down, Left, Right, Home, End, Page Up, Page Down (see `jinxed/src/desktop/event.rs`).

The compiler is `programs/jlc.jl`, in jinx-lang: `jlc <input.jl> <output.jx>`. In arcane, `run jlc ...`; on the host, `build/jxrun build/jlc3.jx programs/hello.jl hello.jx` (`jxrun` runs a `.jx` on Linux; `tools/build.sh` builds it and compiles every program). The build starts from the seed `bootstrap/jlc.jx` and checks that jlc compiles itself to itself; after changing `jlc.jl`, refresh the seed with `tools/bootstrap.sh`. `jlc/` is stage 0, the first compiler, in Rust: it made the first seed and `tools/test-jl.sh` checks that both stages agree byte for byte.

The `.jx` format: a 32-byte header (magic `JX 01 00`, entry, image size, zeroed size, stack size), then the image, loaded at `0x4000_0000`. See `jx/src/lib.rs`.

![arcane M1: boot log and panic screen](docs/m1-screens.png)

## Programs in Rust

Programs can also be written in Rust, on `jrt` (`jrt/`, no dependencies): `jrt::entry!(main)` with `fn main(args: &str) -> i64`, the syscalls (`jrt::sys`), a global allocator that frees and uses memory again (`jrt::heap`, over jinxed's heap: 256 MiB at most), a panic handler (`panic: <message> at <file>:<line>`, exit code 101), the window (`jrt::window`: `open`, `size`, `Pixels`, `draw`, `event`) and the network (`jrt::net::connect(host, port, tls)`, plain or TLS 1.3). Each crate in `apps/` is built for `x86_64-unknown-none` (no SSE), linked at `0x4000_0000` by `jrt/link.ld`, and turned into `/arcane/system/programs/<name>.jx` by `tools/make-jx.py` (`tools/build-apps.sh`, called by `tools/build.sh`). Try `run rhello` on the desktop, `run rhello alloc`, or `run rhello https example.com 443`.

## The desktop

![files in the glass look](docs/glass-files.png)

![settings in the glass look](docs/glass-settings.png)

![tabi in the glass look](docs/glass-tabi.png)

![paint in the glass look](docs/glass-paint.png)

**Liquid glass** is the look arcane starts with: a bar along the top, a dock, jyu in a glass window, glass title bars, menus and login (`jinxed/src/glass.rs` bends and blurs what is behind, on the CPU; `jinxed/src/desktop/draw/liquid.rs`), and settings and files with round groups, switches and a proportional font (`jinxed/src/mac.rs`, shared with the apps through `tabi::glass` and `jui::ui`). Settings > appearance > style goes back to the flat look described below (`style classic` in `/arcane/system/appearance.txt`; `ARCANE_STYLE=classic tools/build.sh` makes such a disk). A disk without the icons gets the flat look too. A window can be clear (`resize(0, 1)`, `jrt::window::clear()`): the top byte of its pixels says how much of the glass behind them shows. Every app of arcane has one; web pages stay solid, and the installer is flat.

Not arcane's own work, and under their own licences, kept beside them: the icons are from [WhiteSur](https://github.com/vinceliuice/WhiteSur-icon-theme) by Vince Liuice (GPL-3.0, `root/arcane/system/icons`), the font is [Inter](https://rsms.me/inter) (SIL Open Font License 1.1, `jinxed/assets/ui-font-LICENSE.txt`).

The look comes from the mockup `docs/mockups/desktop.html`. jinxed draws it itself (`jinxed/src/gfx.rs`, `jinxed/src/desktop/`): the font is DejaVu Sans Mono and the icons are the mockup's, both turned into small alpha masks in `jinxed/assets` by `tools/make-font.py` and `tools/make-assets.js` (the build uses the committed files). The arcane menu opens files, jyu, paint, edit, tabi, settings and the places in `/arcane`, and has lock, restart and shut down. A double click on a desktop icon opens it.

`tools/run-qemu.sh` starts on the desktop (`ARCANE_CURSES=1` gives jyu in text in the terminal). `tools/test-boot.sh` drives the mouse through the QEMU monitor and checks pixels of screendumps.

## arcane on a USB stick

`tools/build.sh` makes `build/arcane.iso`. It needs a UEFI PC (nearly all PCs since 2012); it does not boot in legacy BIOS mode.

- **Ventoy:** copy `build/arcane.iso` to the Ventoy stick like any other ISO and pick it in the Ventoy menu.
- **A stick of its own:** `dd if=build/arcane.iso of=/dev/sdX bs=4M` (this erases the stick).
- **A CD or a virtual machine:** the ISO also boots as a CD; in QEMU: `qemu-system-x86_64 -bios /usr/share/ovmf/OVMF.fd -cdrom build/arcane.iso -m 512`.

The files of `/arcane` are loaded into RAM: what you change is lost at power off, until arcane is installed. What is known to be missing on real PCs: 2.5 gigabit network cards (Realtek's RTL8125, Intel's I225 and I226), wi-fi, and the refresh rate, which stays the one the firmware chose. Secure Boot must be off, as `BOOTX64.EFI` is not signed.

`tools/test-boot.sh` boots the UEFI loader, the ISO as a CD and as a USB stick in QEMU with OVMF (`BOOT_EFI=fat|cd|usb`), and the `usb` and `usb-hub` sessions check the USB keyboard and mouse with the PS/2 controller off, on the PC's ports and behind hubs.

## Installing arcane

Start arcane from its USB stick (see above): the installer opens. It needs a UEFI PC, Secure Boot off, and a disk of 64 MiB or more: NVMe, SATA (AHCI), IDE or USB. With several, the disk step lists them: choose with the arrows or a click. It **erases the whole disk** chosen. The × closes the installer and leaves arcane running from the stick.

1. **disk:** the disk arcane goes on.
2. **account:** a name (a-z, 0-9, `_` and `-`, 16 at most, starting with a letter) and a password (1 to 64 characters), twice.
3. **install:** an MBR with two partitions: the EFI partition (FAT16, 16 MiB, from sector 2048: arcane-boot and jinxed) and jfs (from sector 34816 to the end: every file of the stick, but its account file). Then the account.
4. **done:** remove the stick and restart.

To move an installed arcane to a newer version, start the new stick and choose the disk: the installer says that arcane is on it and updates it, keeping your files.

The installed arcane starts with the login screen. The account lives in `/arcane/system/account.txt`: the name, and the password salted and hashed (PBKDF2-HMAC-SHA256, 200000 rounds; a wrong password then waits 2 seconds). Programs and jsh cannot read, change, move or delete it. If the file is damaged, no one can log in. The disk is not encrypted: anyone who can read it can read your files.

## tabi, the web browser

The look comes from the mockup `docs/mockups/browser.html` (design: `docs/superpowers/specs/2026-12-16-jiro-browser-design.md`). Keys: Ctrl+L goes to the address row, Esc leaves it, Page Up/Down, the arrows, Home and End scroll, and the wheel too. The shield shows what the blocker stopped on the page and turns it off for the site; your own rules go in `/arcane/home/.tabi/rules.txt` (EasyList syntax). tabi keeps the sites you turned the blocker off for, the counts and the recent pages in `/arcane/home/.tabi`. `about:tabi` says what tabi does for your privacy. The lists are data under their own licences (GPL-3.0 and CC BY-SA, see `root/arcane/system/blocker/README.txt`); `tools/fetch-blocker.py` updates the uBlock Origin ones.

What tabi does not do yet: JavaScript (so no YouTube or Gmail), images (they are shown as their alt text), compressed replies, HTTP/2. A port of the real Firefox needs a Unix layer on arcane first.
