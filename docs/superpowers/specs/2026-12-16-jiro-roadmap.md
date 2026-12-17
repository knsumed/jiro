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
6. **M11: boot from a USB stick with Ventoy, on real PCs.** Asked on 2026-12-16. jiro-boot gets a UEFI version (a `BOOTX64.EFI`), and the build makes a `jiro.iso` (UEFI only, as CD and as USB stick) that Ventoy can start. **Done.** On UEFI the desktop uses the GOP framebuffer at the screen's own resolution, which also works on NVIDIA, AMD and Intel cards without a driver. The jfs disk comes inside the ISO and is loaded into RAM (Ventoy gives no second disk). xHCI and USB HID for the keyboard and mouse, since many PCs have no PS/2.
7. **M12: the login manager and the installer.** Asked on 2026-12-16. One account (name and password, kept salted and hashed in `/jiro/system`); the login screen of `docs/mockups/login.html`; the installer of `docs/mockups/installer.html` (disk, account, install, done) creates the account and copies jiro from the USB stick to a disk. **Done.** The installer works on ATA (IDE) disks only.
8. **M13: settings and jfetch.** Asked on 2026-12-16. A settings program with: appearance (themes, dark and light, the accent colour: asked on 2026-12-16, it replaces jiro's red everywhere, on the login screen, the desktop, the installer, jfetch and the settings themselves; kiro already reads it from `/jiro/system/appearance.txt` since M12, and settings will change it live, fonts and text size, scale 100-200 %, minimalist built-in wallpapers), display (resolution; the refresh rate is shown, and can change once a display driver exists), sound, bluetooth and wi-fi (shown now, greyed until their drivers), drivers (what drives each device), account, keyboard and mouse, date and time, power, services, about. `jfetch` (also `neofetch` and `fastfetch` in jsh) prints the logo and the system. Mockups: `docs/mockups/settings.html`, `jfetch.png`. **Done**, with your own pictures as the wallpaper (PNG, baseline JPEG, BMP from `/jiro/home/pictures`). kiro then moved to 1 MiB, so jiro-boot loads up to 3 MiB of it (it was 384 KiB).
9. **M14-M17: network and tabi, the web browser.** A network card driver, IP/TCP/DNS, TLS, then **tabi**: its own small HTML/CSS engine, search with DuckDuckGo or jiro search, an ad blocker using EasyList. Design: `2026-12-16-jiro-browser-design.md`; mockup: `docs/mockups/browser.html`. **M14 done**: e1000, IPv4 (ARP, DHCP, ICMP, UDP, DNS, TCP), `ping` and `get` (plan: `docs/superpowers/plans/2026-12-16-jiro-m14.md`). **M15 done**: TLS 1.3 written for jiro (not a BearSSL port: no C toolchain, and BearSSL has no TLS 1.3), the Mozilla roots, `get https://` (plan: `docs/superpowers/plans/2026-12-17-jiro-m15.md`). Next: tabi (M16).
10. **SATA (AHCI) and NVMe disks.** Most PCs have no ATA disk: the installer and kiro need these to put jiro on a real PC's disk.
11. **Later:** USB storage, Bluetooth, 3D, and the Linux compatibility layer (system calls, ELF, then what Flatpak needs: namespaces, D-Bus, Wayland).
12. **NVIDIA, after the Linux compatibility layer.** Asked on 2026-12-16: take the drivers from Linux rather than write one. The candidates are NVIDIA's open kernel modules (`open-gpu-kernel-modules`, MIT/GPL dual licence, for GTX 16xx/RTX 20xx and newer, with the GSP firmware) and nouveau with Mesa's NVK for Vulkan (MIT). They would run on a small layer that gives them the Linux kernel functions they call (memory, PCI, interrupts, DMA, firmware loading), like FreeBSD's linuxkpi. Until then the GOP framebuffer from M11 shows the desktop on NVIDIA cards, without 3D. This can only be tested on real hardware, not in QEMU.

Rough size: about 20 000-40 000 lines of kiro for daily use in the terminal,
and 150 000-300 000 for a desktop on real hardware.
