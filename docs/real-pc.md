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
- NVMe controllers with pages past 4 KiB or spread doorbells, and SATA disks of 4 KiB blocks: tried on software models only.

- **Bluetooth adapters that need a firmware file**, those inside laptops too, as they hang on USB: Intel (7260 to 9560, AX200, AX201, AX210, AX211), Realtek (RTL8723 to RTL8852), MediaTek (MT7921, MT7922), Qualcomm and Atheros (AR3012, QCA6174 and its family) and Broadcom with a file of its own. Each was only tried against a model in software, written from the same descriptions as the driver, with the real files: every byte arrived, and what was wrong in both is wrong here. Guesses: the pause after each chip starts again, MediaTek's order of registers, which part of Realtek's newer files a chip wants, and boards of Qualcomm's that want a file named after them (the common one is loaded). A second reader compared the loaders with FreeBSD's iwmbtfw, rtlbtfw and ath3kfw, and with Linux' btmtk.c; every file on the disk goes through them in the tests. Still doubts: whether Qualcomm's and MediaTek's answer plain commands before they have their files, as those that are not known by their USB number are asked first who made them; a MediaTek one under another maker's number that answers keeps the program it has; a Realtek one that kept its patches through a warm restart keeps them, even older ones; an Intel one whose loading broke off is not sent back to its loader, so it may need the PC turned off; Qualcomm's ROM 2.1 (201) cannot start, as its file says that it is for 2.0; and more AR3012 numbers exist than FreeBSD's list, which are left without their patch. Not there: Intel's BE200 and later, Qualcomm's WCN6855 and later, and Broadcom's files, which nobody may give away. `bluetooth` in jsh and the settings say which file is missing; the report has a line for each step.
- **The microphone of a Bluetooth headset**: tried with a headset and an adapter in software. Guesses: that an adapter without the sixth setting takes mSBC in small pieces in the first one, that Realtek's take it at all, and that headsets are content with a PC that never has a call. As with every microphone here, a program that records goes on while the screen is locked. If the sound of calls is broken, the lines of the report that begin with `bluetooth: microphone` and `bluetooth: no link` say the most.

## What cannot work today

- **Secure Boot**: arcane is not signed.
- **Devices on an I2C bus that the firmware uses too** (some Atom tablets, some AMD laptops), those on other controllers than DesignWare's, and touch screens and touchpads on SPI.
- **Wi-Fi inside the PC**, Bluetooth adapters that are not on USB (on a serial port, as in tablets and ARM laptops, or on PCIe, as Intel's BE200 with some chipsets), the microphone of a Bluetooth headset on a PC without xHCI, and headsets with one side that only know calls (HFP without A2DP), SoundWire and DSP sound of laptops since about 2019.
- **Disks behind Intel RST, VMD or other RAID**: choose AHCI, or NVMe without VMD, in the firmware's settings.
- **Graphics**: only the screen the firmware set up, in its size; no change of mode, no second screen, no brightness.
- **32-bit UEFI** (some tablets), and CPUs older than x86-64 with SSE2.
- PCI segments but the first, and a device's registers past 256 bytes (ECAM is not used; no driver needs it).
- One CPU is used, however many there are.
- What the CPU can do against hostile programs and arcane does not ask of it (Meltdown, Spectre): [security.md](security.md).
- A panic before the memory is mapped (the first milliseconds) shows on the serial port only, on UEFI.
- Thunderbolt and USB4 docks that need a driver; Fn keys that are the firmware's own.
