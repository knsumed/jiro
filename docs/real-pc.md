# arcane on a real PC

arcane has been started in virtual machines only. This page says what was read again and changed for PCs from about 2012 on, what is a guess until somebody tries it, and what cannot work. **Nothing here was seen on a real PC.** If you try one, send the report (below): it is what is needed most.

## Try it

1. Write `build/arcane.iso` to a USB stick (with `dd`, or Rufus in "DD" mode), or put it on a Ventoy stick.
2. In the firmware's settings turn **Secure Boot off** (arcane is not signed, and the firmware then refuses it with its own message, before any code of arcane runs), and the disks from "RAID", "RST" or "VMD" to **AHCI** if you want arcane to see them. Windows may then need a change of its own to start: put it back after.
3. Start from the stick. arcane writes to no disk of the PC until you go through its installer.
4. Use a **USB keyboard and mouse** if those of a laptop do not answer.

## The report

- `report` in jsh writes `ARCANE-REPORT.TXT`: on a FAT or exFAT stick that is plugged in, else on the stick arcane started from.
- **hardware report** in kumi, the boot menu, does the same without a desktop, services, or the machine's own ACPI code: for a PC where arcane does not come up. It waits for a stick if there is none.
- After a panic or a hang, reset the PC with its reset button or let the panic do it (30 s) and start arcane again: if the memory kept its power, what arcane said before is in `/arcane/system/logs/report.txt` on an installed arcane, else on the stick it started from, and a notification says so. Turned off, the messages are gone: take a photo of the panic screen, which has the last ones.

The stick made with `dd` has its files in an EFI partition, which Linux and macOS show and Windows may hide: with Windows, plug in a second stick before you ask for the report.

It holds: the PC's maker, model and firmware version, the CPU and what it can do, the memory map, the screen, the names of the ACPI tables, the PCI and USB devices with their numbers and which are driven, the disks' models and sizes, what arcane has no driver for, and jinxed's messages. It holds **no** MAC or IP address, serial number, UUID, account, file name or command: the first are never read for it, and in the messages they are replaced (`jinxed::klog::scrub`). It is plain text: read it before you send it.

## What was looked at

| | Before | Now | Tried in QEMU |
|---|---|---|---|
| 8254 timer whose clock the firmware stopped, no 8259 | no tick: arcane stood still | the tick is waited for at boot; without it, the local APIC's timer and the I/O APIC (MADT with its overrides and NMI) | `pit=off`, `pic=off` |
| Delays | counted port 0x80 writes and CPU cycles | the CPU's cycle counter, measured by HPET, the ACPI timer or the 8254, or told by CPUID 15h/16h | with and without HPET |
| x2APIC left on by the firmware | not handled | used as it is | **no**: QEMU has it with KVM only |
| No PS/2 controller (reads 0xFF), slow one (SMM) | waits | looked for, every wait bounded by time | `i8042=off` |
| No serial port | each letter waited | one test at boot, then nothing | `-serial none` |
| UEFI: memory map | up to a fixed number of regions | 2048 descriptors, sorted, the 64 largest kept | OVMF; host tests |
| UEFI: loader placed above 4 GiB, any page tables or CR4 | could stop | goes through 32-bit code with tables below 4 MiB | 4 GiB of memory |
| UEFI: screens | up to a few modes | the firmware's own mode, any stride, RGB, BGR or bit masks, to 3840x2400; larger ones in part | 3840x2160 |
| Devices left running by the firmware | left as they were | bus mastering and MSI off before use, BIOS handoff for xHCI, EHCI and AHCI, devices woken to D0 | yes |
| Several USB 3 controllers, ports without power, slow ports | the first controller only | four, ports powered, warm reset | two |
| PCI | a scan for each driver | one scan of all 256 buses, bridges opened, 64-bit addresses | bridges; a BAR at 0xC000000000 |
| CPU | some bits set blindly | CPUID before NX, SMEP, SMAP, UMIP, XSAVE (AVX, AVX-512), MCE, RDRAND; control registers set to known values | `max`, `Haswell`, `EPYC`, `qemu64`, `qemu64` without NX |
| Machine checks and NMI | a panic without a word | the banks are said, those the firmware left too; an NMI is counted | injected |
| A panic at boot on UEFI | black screen | the red screen from the moment memory is mapped | yes |

## Guesses

Written from the specifications, with nothing to try them on:

- x2APIC; CPUs that tell their clock by CPUID only; firmware that takes long to give back USB or SATA.
- Framebuffers of bit masks, or with an odd first address.
- Firmware that leaves the CPU's MTRRs in a strange state: drawing may be slow. jinxed asks for write combining on the screen, which such a state can overrule.
- The kept messages: some firmware clears or tests the memory at each reset, and then there are none.
- Suspend to RAM: see the README.
- **Keyboards, touchpads and touch screens on I2C** (I2C-HID), most laptops' touchpads since about 2015: the driver was only tried against a model of the controller on the host, and QEMU has none. Guesses are the reset of the controllers of Haswell and of the Atoms, the controllers newer than Meteor Lake, clocks where the firmware does not tell them, and power that only the chipset's driver for its pins would turn on. The report has a line for each device, with what it answered. If yours does not work, it is the most useful line of the report.
- Realtek's RTL8125 and RTL8126 and Intel's I225 and I226 network cards: tried on software models only. Without Realtek's patches for the PHY, 2.5 and 5 gigabit may not hold on some boards.
- **The brightness of a laptop's panel**: by the machine's ACPI code (`_BCL`, `_BCM`), tried in QEMU with a table of its own; where that is missing or changes nothing, by the pulses of Intel's graphics (Broadwell to Raptor Lake) or AMD's (Raven, Picasso, Renoir, Lucienne, Cezanne, Barcelo), tried on software models only. Of those pulses only the length is written, and only if the firmware has them running (on AMD's without the lock of its registers, which Linux takes: a guess that one write needs none); to start them again after a sleep takes the driver below. The two brightness keys of a PS/2 keyboard are Dell's; others send ACPI notifications or USB's own keys.
- **Intel's display engine** (Core of the 6th to 14th generation, Elkhart and Jasper Lake; `jinxed/src/igpu/`): everything it does, for only a software model of it was there. So it is **off** until "own driver" is turned on in settings > display: until then arcane only reads its registers, and only for the hardware report, which says what the driver would do (please send that one first). Turned on, it is tried at once, and without a "keep" within 15 seconds the firmware's screen comes back. `/arcane/system/display-driver.txt` has `on`, `off`, or `trying` from before the screen is taken until the desktop has run for two minutes and was used after that, with the password given: a start that ends before turns the driver off, and says so. A black screen: turn the PC off within these two minutes, or do not touch the keys, and the next start has the firmware's screen; safe mode never uses the driver. It takes over the screens the firmware lit only if each of their registers says what is expected, and leaves them alone otherwise (the boot messages and the report say why). A picture that does not come goes back to what the firmware had set; one that comes out wrong cannot be seen by arcane. A panel is only switched off and on, for a dark screen or a sleep, if the power sequencer that arcane knows (the first of the two of newer chips) says that this panel is on, and has the times that protect it; else only its light goes off, and arcane does not sleep by itself. Panels that refresh themselves (PSR), a refresh rate that varies (VRR), DSI, compressed pictures and links whose clock the chip chose itself are left alone or never switched off. All of it was compared a second time, step by step, with i915's files (Linux 6.12): that finds what is told wrong, not what a real PC does. Most in doubt: that memory given to the display engine is seen through its window as i915 has it, the training of DisplayPort links, HDMI's signal levels where the PC's maker does not tell them, the shares of the display buffer with two screens, and all of the way back from a sleep. arcane therefore only sleeps by itself on such a PC once a sleep that was asked for came back.
- NVMe controllers with pages past 4 KiB or spread doorbells, and SATA disks of 4 KiB blocks: tried on software models only.

## What cannot work today

- **Secure Boot**: arcane is not signed.
- **Devices on an I2C bus that the firmware uses too** (some Atom tablets, some AMD laptops), those on other controllers than DesignWare's, and touch screens and touchpads on SPI.
- **Wi-Fi inside the PC, and Bluetooth that needs a firmware file** (adapters on USB that start by themselves work), the microphone of a Bluetooth headset, SoundWire and DSP sound of laptops since about 2019.
- **Disks behind Intel RST, VMD or other RAID**: choose AHCI, or NVMe without VMD, in the firmware's settings.
- **Graphics**: nothing is drawn by a graphics chip (no 3D). What is missing, by maker:
  - Intel: Broadwell, Apollo and Gemini Lake and older (only their brightness, from Broadwell on), Rocket Lake on a board with a chipset of the 400 series, Meteor Lake and later, and the Arc cards; second screens on USB-C and on Thunderbolt, several on one DisplayPort (MST), with compressed pictures (DSC), or HDMI past 340 MHz (4K at 60 Hz; past 165 MHz only if the screen says so); HDMI with sound; panels on DSI; a second screen with a picture of its own. 4K panels are drawn where they are shown, so they may tear.
  - AMD: only the brightness of the chips named above. AMD publishes no manual of its display engine (DCN); what is open is Linux' driver, under MIT but very large, with tables for each chip and calls into the firmware's own code (DMUB). A mode change needs all of that: arcane keeps the firmware's screen.
  - NVIDIA: nothing. Cards since Turing want NVIDIA's signed firmware (GSP), of some tens of megabytes, before they change a mode; the papers of open-gpu-doc cover parts of the display class only.
  - On all but Intel's above: the size the firmware chose, one screen (or more, if the firmware shows the same on them), and none after a sleep unless the firmware lights it.
- **32-bit UEFI** (some tablets), and CPUs older than x86-64 with SSE2.
- PCI segments but the first, and a device's registers past 256 bytes (ECAM is not used; no driver needs it).
- One CPU is used, however many there are.
- What the CPU can do against hostile programs and arcane does not ask of it (Meltdown, Spectre): [security.md](security.md).
- A panic before the memory is mapped (the first milliseconds) shows on the serial port only, on UEFI.
- Thunderbolt and USB4 docks that need a driver; Fn keys that are the firmware's own.
