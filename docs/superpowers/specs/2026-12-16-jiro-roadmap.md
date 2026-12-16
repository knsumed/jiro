# jiro — Roadmap after v0.1

Decided on 2026-12-16: **native first**. jiro gets its own, stupidly simple
versions of what Linux desktops use (a service manager like systemd, a sound
server like PipeWire, a graphics API in the spirit of Vulkan, a Bluetooth
stack like BlueZ). A Linux compatibility layer, which would let real Linux
programs run (Flatpak apps, BlueZ, PipeWire, Mesa), comes much later, as a
separate part of kiro in the way of Fuchsia's Starnix. It never replaces the
jiro parts.

License: MIT (`LICENSE`). GPL programs, if ever used, ship as separate
programs under their own license.

## Order

1. **M6: self-hosting jiro-lang.** The jl compiler is written in jl. File syscalls for programs.
2. **M7: multitasking.** The cooperative scheduler from the design: several programs at once, each in its own address space; `yield`, `wait`.
3. **M8: services, the stupidly simple systemd.** One text file per service in `/jiro/system/services/`:
   ```
   run clock
   start at boot
   restart on crash
   ```
   jsh commands: `services`, `start <name>`, `stop <name>`. Each service writes its output to `/jiro/system/logs/<name>.txt`. No unit dependencies, sockets or timers in the first version.
4. **M9: sound.** An AC'97 or HDA driver, and a small sound server that mixes the streams of programs.
5. **M10: graphics and mouse.** A framebuffer driver (Bochs/virtio-gpu 2D), PS/2 mouse, a simple drawing API, and then the desktop from `docs/mockups/desktop.html`.
6. **M11-M14: network and tabi, the web browser.** A network card driver, IP/TCP/DNS, TLS, then **tabi**: its own small HTML/CSS engine, search with DuckDuckGo or jiro search, an ad blocker using EasyList. Design: `2026-12-16-jiro-browser-design.md`; mockup: `docs/mockups/browser.html`.
7. **Later:** PCI and USB, Bluetooth, 3D, and the Linux compatibility layer (system calls, ELF, then what Flatpak needs: namespaces, D-Bus, Wayland).

Rough size: about 20 000-40 000 lines of kiro for daily use in the terminal,
and 150 000-300 000 for a desktop on real hardware.
