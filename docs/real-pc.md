# arcane on a real PC

arcane has been started in virtual machines only. This page says what was read again and changed for PCs from about 2012 on, what is a guess until somebody tries it, and what cannot work. **Nothing here was seen on a real PC.** If you try one, send the report (below): it is what is needed most.

## Try it

1. Write `build/arcane.iso` to a USB stick (with `dd`, or Rufus in "DD" mode), or put it on a Ventoy stick.
2. In the firmware's settings turn **Secure Boot off** (arcane is not signed, and the firmware then refuses it with its own message, before any code of arcane runs), and, only if the PC has **one plain disk and no RAID**, SATA disks from "RAID" or "RST" to **AHCI** if you want arcane to see them (NVMe disks behind "VMD" or "RST" should be found as they are; if not, change that too). Windows may then not start until it is put back. Disks that belong to an Intel RAID, or that Optane speeds up, are left out in every setting: arcane does not show them, and the report says so.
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
| USB Ethernet adapters and docks | CDC (ECM, NCM) and RNDIS | ASIX AX88772 to AX88179A by their own protocol; Realtek's RTL8152, 8153 and 8156 through their second configuration (CDC) | software models of both, as USB devices |
| Sound of laptops (HD Audio) | the pins as the firmware left them | corrections for about 55 PCs and docks with Realtek codecs, amplifiers by GPIO and EAPD, each only with the codec and the PC it was written for; Intel's controllers with a DSP used without it | the codec of QEMU only |
| NVMe disks behind Intel VMD or RST | not seen | the PCI bus behind VMD is scanned, and NVMe moved behind the SATA controller by RST found; any disk inside the PC that Intel's RAID signed, behind these or not, is left out, and so is one whose end cannot be read | **no**: host tests |
| Card readers on PCI Express | SDHCI only | Realtek's RTS5209, 5227, 5229, 522A, 5249 and 525A | **no**: host tests |
| Keys of laptops that ACPI tells | nothing | volume, mute, microphone and Wi-Fi of ThinkPads; volume and mute of Asus | **no**: a table made for the tests |

## Guesses

Written from the specifications, with nothing to try them on:

- x2APIC; CPUs that tell their clock by CPUID only; firmware that takes long to give back USB or SATA.
- Framebuffers of bit masks, or with an odd first address.
- Firmware that leaves the CPU's MTRRs in a strange state: drawing may be slow. jinxed asks for write combining on the screen, which such a state can overrule.
- The kept messages: some firmware clears or tests the memory at each reset, and then there are none.
- Suspend to RAM: see the README.
- **Keyboards, touchpads and touch screens on I2C** (I2C-HID), most laptops' touchpads since about 2015: the driver was only tried against a model of the controller on the host, and QEMU has none. Guesses are the reset of the controllers of Haswell and of the Atoms, the controllers newer than Meteor Lake, clocks where the firmware does not tell them, and power that only the chipset's driver for its pins would turn on. The report has a line for each device, with what it answered. If yours does not work, it is the most useful line of the report.
- Realtek's RTL8125 and RTL8126 and Intel's I225 and I226 network cards: tried on software models only. Without Realtek's patches for the PHY, 2.5 and 5 gigabit may not hold on some boards.
- **Realtek's Wi-Fi**, on USB (RTL8188CU, 8192CU, 8188EU, 8188FTV, 8192EU, 8811AU, 8821AU, 8812AU, 8811CU, 8821CU, 8812BU, 8822BU, 8812CU, 8822CU) and in laptops (RTL8821CE, 8822BE, 8822CE): no real one was tried. The sticks ran in QEMU against software written from the same public drivers, the cards on the host only. What to look at first if one stays deaf or is slow: the order in which its power is switched; how the board is wired (the factory's memory tells it, a wiring that is not known is refused and said); how loud it sends (the values that every country allows, so it may be quieter than under another system); the RTL8811AU, 8821AU and 8812AU, whose two halves of the radio are not evened out (FreeBSD does not either); the RTL8822C, whose power amplifier is not corrected; the antenna that a card shares with Bluetooth; and cards that sleep too deeply on the PCI Express bus (its sleep is turned off). The log has a line with the step at which one stopped (`wifi: ... stopped: ...`) and the last register asked.
- **Intel's Wi-Fi cards inside PCs** (AX200, AX201, AX210, AX211; 7260, 7265, 3160, 3165, 3168, 8260, 8265, 9260, 9560): written after OpenBSD's drivers and tried against a model of the card on the host only, QEMU has none. The model was written from the same reading of the same sources, so it cannot find what was read wrong. Both sources were then read a second time against the driver, by another reader, which found five faults; what follows is what neither source settles. Guesses are: which bits of the AX201's and AX211's many numbers need which program; that AX cards send frames that jinxed encrypted itself, and where they put the two bytes of padding in frames they did not decrypt (OpenBSD lets the card do it there); the layout of the AX cards' scan message in the version of their file; asking for a hidden name and for all names in one scan; the delay they are told the PC takes to wake its memory; for the older ones, the way down the list of speeds, and the first form of the message that empties their queue when a network is left (OpenBSD sends them the second, but Intel's files name the first). Two sources of "a part of the program was copied" are taken, as OpenBSD waits for one and clears the other. The report has a line for each step: the card and its chip, its file, that its program runs, the channels and antennas it found, or where it stopped and what the program said. If yours does not work, those lines are what is needed.
- **USB Ethernet**: ASIX's adapters answered a model only, written from OpenBSD's axe and axen. Realtek's have no driver of their own: they are asked for their CDC configuration, and one that has none, or does not carry data in it, will not work. The AX88172 and AX88178 are left out.
- **Sound of laptops**: the corrections of pins and amplifiers come from OpenBSD and FreeBSD and none was heard. Intel's sound DSP (Skylake and later) is passed by, as OpenBSD does; a PC whose codec hangs behind the DSP alone stays silent. GPIOs are raised for whole makers in a few cases, as the sources do (HP and Dell with four IDT codecs); for Acer only with six Realtek codecs of about 2006, which is narrower than FreeBSD and a guess: another old Acer may stay silent. The report has a line with the controller, the codec and the PC's numbers.
- **NVMe behind Intel VMD or RST**: from FreeBSD's vmd and ahci drivers alone (OpenBSD's was not found), tried on models of the registers. Nothing is written that should outlast a restart. What is behind a switch or a Thunderbolt box there is left out. Members of a RAID are known by Intel's signature, in the last block but one, as FreeBSD knows them: those of other makers (AMD, Promise, a RAID made by Windows or Linux) are **not** known, and look like plain disks.
- **Realtek's card readers**: from OpenBSD's and FreeBSD's rtsx, tried on a model of the registers, at the card's ordinary high speed (no UHS). The lines are set to 3.3 V before a card gets power. How strongly they are driven is FreeBSD's default, not what the PC's maker asked for.
- **Keys by ACPI**: from OpenBSD's acpithinkpad and acpiasus. Most laptops send the volume keys as ordinary keys, which work already.
- NVMe controllers with pages past 4 KiB or spread doorbells, and SATA disks of 4 KiB blocks: tried on software models only.
- **Webcams** (USB Video Class, also those inside most laptops): tried with a camera written for QEMU only. Guesses are cameras that are slow to agree on a format, those that need a quirk Linux knows them by, and USB 3 cameras, of which only the settings up to 4096 bytes in each interval are used.

## What cannot work today

- **Secure Boot**: arcane is not signed.
- **Devices on an I2C bus that the firmware uses too** (some Atom tablets, some AMD laptops), those on other controllers than DesignWare's, and touch screens and touchpads on SPI.
- **Wi-Fi inside the PC, but for Realtek's RTL8821CE, 8822BE and 8822CE and Intel's cards from 7260 to AX211** (see Guesses), such as MediaTek's cards, Intel's of Wi-Fi 7 (BE200) and those before 2013; Realtek's RTL8188GU, for which there is no public driver under a licence that arcane can use, and its Wi-Fi 6 sticks. **Bluetooth that needs a firmware file** (adapters on USB that start by themselves work), the microphone of a Bluetooth headset, sound chips on SoundWire or I2S, and **microphones wired to Intel's DSP** (most laptops since about 2019: no firmware is loaded into it).
- **SATA disks in RAID mode, and disks that are members of a RAID** (Intel's are known by their signature, and never shown or written, in AHCI mode too).
- **Realtek's RTS5260, RTS5261, RTL8402 and RTL8411 card readers**, and eMMC that only ACPI tells of (some Atom tablets).
- **Keys that come by WMI or Intel's "HID events"** (Dell, HP, newer Asus), and the speed of fans.
- **Graphics**: only the screen the firmware set up, in its size; no change of mode, no second screen, no brightness.
- **32-bit UEFI** (some tablets), and CPUs older than x86-64 with SSE2.
- Cameras of recent laptops that are not on USB (MIPI, behind Intel's IPU).
- PCI segments but the first, and a device's registers past 256 bytes (ECAM is not used; no driver needs it: VMD brings its own window).
- One CPU is used, however many there are.
- What the CPU can do against hostile programs and arcane does not ask of it (Meltdown, Spectre): [security.md](security.md).
- A panic before the memory is mapped (the first milliseconds) shows on the serial port only, on UEFI.
- Thunderbolt and USB4 docks that need a driver; Fn keys that are the firmware's own.
