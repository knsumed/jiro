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
- **Realtek's Wi-Fi**, on USB (RTL8188CU, 8192CU, 8188EU, 8188FTV, 8192EU, 8811AU, 8821AU, 8812AU, 8811CU, 8821CU, 8812BU, 8822BU, 8812CU, 8822CU) and in laptops (RTL8821CE, 8822BE, 8822CE): no real one was tried. The sticks ran in QEMU against software written from the same public drivers, the cards on the host only. What to look at first if one stays deaf or is slow: the order in which its power is switched; how the board is wired (the factory's memory tells it, a wiring that is not known is refused and said); how loud it sends (the values that every country allows, so it may be quieter than under another system); the RTL8811AU, 8821AU and 8812AU, whose two halves of the radio are not evened out (FreeBSD does not either); the RTL8822C, whose power amplifier is not corrected; the antenna that a card shares with Bluetooth; and cards that sleep too deeply on the PCI Express bus (its sleep is turned off; Linux also turns off the RTL8821CE's completion timeout, and the RTL8822CE's 0x725 in its own PCI Express registers, which jinxed does not). A second reading found no answer to these: USB 13b1:0043 stands under both the RTL8822BU and the RTL8822CU in Linux (jinxed takes the first); Linux corrects how the RTL8822C's second radio gives way to Bluetooth on some boards, and sets the oscillator again when it gets warmer. A stick whose memory has no power for sending gets a value in the middle (0x2D of 0x3F, FreeBSD's). The log has a line with the step at which one stopped (`wifi: ... stopped: ...`) and the last register asked.
- **MediaTek's Wi-Fi**, in laptops (MT7921, MT7922, AMD RZ608 and RZ616: PCI 14c3:7961, 7920, 7922, 0608, 0616 and 0b48:7922) and on USB (0e8d:7961, 3574:6211, 0846:9060, 0846:9065, 35bc:0107): no real one was tried. The stick ran in QEMU against software written from the same public drivers, the cards on the host only. What to look at first if one does not start or stays deaf: who owns the chip after the power on, after another system and after a suspend; its rings, which jinxed sets up even if they never came to rest (Linux gives up); how it changes its channel, which jinxed orders as OpenBSD does (Linux asks the chip's program for time on a channel); how it searches, one channel of 100 ms at a time, asking for all names and the hidden ones together (Linux gives a whole list, and asks for the names only); that frames of several in one are left whole, as jinxed has the keys and not the chip (Linux lets the chip take them apart); the loudness, 20 dBm at most, without MediaTek's tables for each country, so it may be too loud or too quiet for yours; the MT7920, which only its number tells from the MT7921; the first speed it tries, as it is told that the access point is as loud as can be (Linux says how loud it was, once it heard it); the short pause of 802.11n, which it never uses to send, as jinxed does not note whether the access point can hear it; frames sent to an access point that is being left: if the chip forgets them without a word, jinxed starts it again after 10 seconds (Linux only loses their memory); and a card whose reset leaves its old program running, which is then used as it is, as OpenBSD does (Linux loads it again). A card that shares its antenna with Bluetooth is left to its program. The log has a line with the step at which one stopped (`wifi: ... stopped: ...`), the version of its program, the last command and the last register asked.
- NVMe controllers with pages past 4 KiB or spread doorbells, and SATA disks of 4 KiB blocks: tried on software models only.

## What cannot work today

- **Secure Boot**: arcane is not signed.
- **Devices on an I2C bus that the firmware uses too** (some Atom tablets, some AMD laptops), those on other controllers than DesignWare's, and touch screens and touchpads on SPI.
- **Wi-Fi inside the PC, but for Realtek's RTL8821CE, 8822BE and 8822CE and MediaTek's MT7921 and MT7922** (see Guesses), such as MediaTek's older ones and the MT7925; the sticks MT7601U, MT7610U and MT7612U; Realtek's RTL8188GU, for which there is no public driver under a licence that arcane can use, and its Wi-Fi 6 sticks. **Bluetooth that needs a firmware file** (adapters on USB that start by themselves work), the microphone of a Bluetooth headset, SoundWire and DSP sound of laptops since about 2019.
- **Disks behind Intel RST, VMD or other RAID**: choose AHCI, or NVMe without VMD, in the firmware's settings.
- **Graphics**: only the screen the firmware set up, in its size; no change of mode, no second screen, no brightness.
- **32-bit UEFI** (some tablets), and CPUs older than x86-64 with SSE2.
- PCI segments but the first, and a device's registers past 256 bytes (ECAM is not used; no driver needs it).
- One CPU is used, however many there are.
- What the CPU can do against hostile programs and arcane does not ask of it (Meltdown, Spectre): [security.md](security.md).
- A panic before the memory is mapped (the first milliseconds) shows on the serial port only, on UEFI.
- Thunderbolt and USB4 docks that need a driver; Fn keys that are the firmware's own.
