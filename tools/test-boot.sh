#!/usr/bin/env bash
# Boot tests in QEMU (headless). Builds two images and checks the serial log
# (COM1) and the VGA text screen of each:
#  1. build/arcane.img        boots, maps memory, loads the IDT
#  2. build/arcane-panic.img  reads address 0 and must show the panic screen
#  3. build/arcane.img again   types keys into jyu (QEMU sendkey) and checks
#     Tab completion, history (Up) and command output
#  4. build/arcane.img again   a jsh session: ls, cat, cd, where with Tab on paths
#  5. build/arcane.img again   runs jinx-lang programs in ring 3 (hello, count,
#     crash) and checks jsh still works after a crash
#  6. files: write, add, make, move, cat, disk on the jfs disk; then a second
#     boot on the same disk still has the file; then a boot with no disk;
#     then a disk of 6000 more files and a path of 255 bytes (many)
#  7. selfhost: jlc compiles a program, then itself, inside arcane
#  9. tasks: programs at the same time: go, tasks, stop, Ctrl+C, spawn and
#     wait, and the prompt redrawn under a background program's output
# 11. sound: beep, two at once, Ctrl+C, volume, tune, play (the recorded
#     sound is checked by tools/check-sound.py)
# 10. services: start at boot, start, stop, restart on crash, logs, bad files
#  8. hostile: programs from tests/hostile that try to hurt the kernel (the
#     direction flag, registers after a syscall, memory not given back)
# 18. protections: memory that is not code, AVX, on several CPUs
# 12. linux: Linux programs from tests/linux (musl and Rust builds)
#     linux-calls: seccomp, ptrace, IPC; ltp: the Linux Test Project;
#     linux-tools: strace, gdb, tmux, sshd...
# 17. programs-linux: everyday Linux programs, as Alpine packages them
# 13. wayland: Linux programs' windows through jinxed's Wayland compositor
# 14. vulkan: Vulkan on the CPU (lavapipe), vulkaninfo and vkcube
# 18. resolution: another size for the screen while arcane runs; gl: OpenGL with
#     the host's GPU (virgl)
# 17. procfs: /proc, /sys and /dev, by a test and by ps, top, lsof...
# 16. wine: Windows programs through Wine, a console one, a window and Direct3D 11
# 14. net, inet, tls, tabi, ipv6: the network (arcane's programs, then Linux
#     programs through the socket API); net-cards, net-cable: every card
#     QEMU has, the cable pulled, two cards
# 17. notify: toasts, the bell's list, D-Bus notifications and the portal
# 15. kumi: the boot menu of arcane-boot, its countdown, text mode, safe mode,
#     the disk check, on BIOS and UEFI
# 18. cpus: four CPUs: speed, stress, a hostile program, sleep and end
# 17. big-jinxed: a jinxed of 10 MiB, by BIOS, by UEFI, installed, and updated
# Each boot gets a fresh copy of build/arcane-disk.img unless BOOT_DISK names a
# disk image (kept between boots) or is "none". BOOT_WAIT is how long to wait
# after the last key (seconds, default 1); BOOT_TIMEOUT how long QEMU may run
# in all (seconds, default 90). BOOT_MENU: the keys for kumi, the boot menu,
# typed once arcane-boot says on COM1 that it shows it (default "ret": arcane at
# once; "" lets the countdown run); the other keys start some seconds later,
# once jinxed says that jyu is ready.
set -u
cd "$(dirname "$0")/.."
ok=1
# Most parts click on the flat desktop; "glass" has the other.
export ARCANE_STYLE=classic

# boot IMG NAME [KEYS...]: boots IMG, types KEYS (QEMU key names, one
# "sendkey" each; "pauseN" waits N seconds), writes build/NAME.serial and
# build/NAME.vga
boot() {
  local img=$1 name=$2; shift 2
  rm -f "build/$name.serial" "build/$name.vga" "build/$name.ppm"
  local drives=(-drive "format=raw,file=$img,index=0")
  # BOOT_SOUND=FILE.wav: an AC'97 card (BOOT_SOUND_CARD=hda: HD Audio)
  # whose sound is recorded in FILE.
  if [ -n "${BOOT_SOUND:-}" ]; then
    rm -f "$BOOT_SOUND"
    drives+=(-audiodev "wav,id=snd,path=$BOOT_SOUND")
    if [ "${BOOT_SOUND_CARD:-}" = hda ]; then drives+=(-device intel-hda -device hda-output,audiodev=snd)
    else drives+=(-device AC97,audiodev=snd); fi
  fi
  # BOOT_EFI: start with the UEFI firmware (OVMF) from "fat" (the folder
  # build/esp as a disk), "cd" (build/arcane.iso as a CD) or "usb" (the same
  # file as a USB stick). The files then come from there: no second disk.
  local start=2
  case "${BOOT_EFI:-}" in
    "") ;;
    *) cp /usr/share/OVMF/OVMF_VARS_4M.fd build/ovmf-vars.fd
       # BOOT_MODE=WxH: the screen the firmware's settings ask for.
       [ -n "${BOOT_MODE:-}" ] && python3 -c '
import struct, sys, uuid
w, h = map(int, sys.argv[1].split("x"))
name, data = "PlatformConfig\0".encode("utf-16-le"), struct.pack("<II", w, h)
guid = uuid.UUID("7235c51c-0c80-4cab-87ac-3b084a6304b1").bytes_le
# A variable at the start of the empty store, as edk2 writes them.
v = struct.pack("<HBBIQ16xIII", 0x55AA, 0x3F, 0, 3, 0, 0, len(name), len(data)) + guid + name + data
with open("build/ovmf-vars.fd", "r+b") as f: f.seek(0x64); f.write(v)' "$BOOT_MODE"
       drives=(-drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd
               -drive if=pflash,format=raw,file=build/ovmf-vars.fd -m 512)
       start=5
       case $BOOT_EFI in
         fat) drives+=(-drive format=raw,file=fat:rw:build/esp) ;;
         cd) drives+=(-cdrom "${BOOT_ISO:-build/arcane.iso}") ;;
         # disk: build/target.img (or BOOT_TARGET), where the installer put arcane
         disk) drives+=(-drive "format=raw,file=${BOOT_TARGET:-build/target.img},if=ide,index=1") ;;
         # sata, nvme: build/target-sata.img behind an AHCI controller, or
         # build/target-nvme.img as an NVMe disk
         sata) drives+=($(sata_disk build/target-sata.img)) ;;
         nvme) drives+=($(nvme_disk build/target-nvme.img)) ;;
         usb) drives+=(-device qemu-xhci -drive if=none,id=stick,format=raw,file=build/arcane.iso
                       -device usb-storage,drive=stick) ;;
         # usbdisk: build/target-usb.img as a USB disk
         usbdisk) drives+=(-device qemu-xhci -drive if=none,id=ud,format=raw,file=build/target-usb.img
                           -device usb-storage,drive=ud) ;;
       esac ;;
  esac
  [ -n "${BOOT_EFI:-}" ] || case "${BOOT_DISK:-fresh}" in
    none) ;;
    # iso-cd, iso-usb: build/arcane.iso alone, on a BIOS.
    iso-cd) drives=(-m 512 -cdrom build/arcane.iso) ;;
    iso-usb) drives=(-m 512 -device qemu-xhci -drive if=none,id=stick,format=raw,file=build/arcane.iso
                     -device "usb-storage,drive=stick,bootindex=0") ;;
    fresh) cp build/arcane-disk.img build/test-disk.img
           drives+=(-drive format=raw,file=build/test-disk.img,index=1) ;;
    *) drives+=(-drive "format=raw,file=$BOOT_DISK,index=1") ;;
  esac
  # BOOT_VGA: the display adapter. cirrus (the default) has no BGA, so arcane
  # stays in text mode and build/NAME.vga holds the screen; std and virtio
  # give the desktop, saved as build/NAME.ppm.
  # gl: virtio-gpu that draws with the host's GPU (its OpenGL: Mesa's, on the
  # CPU here), on an X screen of its own; xshot:NAME takes its picture.
  local vga=${BOOT_VGA:-cirrus} run=() show=(-vga "${BOOT_VGA:-cirrus}" -display none)
  if [ "$vga" = gl ]; then
    run=(xvfb-run -a -f build/xauth -s "-screen 0 1280x800x24")
    show=(-vga none -device virtio-vga-gl -display "sdl,gl=on")
  fi
  # ARCANE_SMP=N: N CPUs in every part.
  [ -n "${ARCANE_SMP:-}" ] && drives+=(-smp "$ARCANE_SMP" -accel "tcg,thread=multi")
  { for _ in $(seq 300); do grep -q "kumi: menu" "build/$name.serial" 2>/dev/null && break; sleep 0.1; done
    # shellcheck disable=SC2086
    send ${BOOT_MENU-ret}
    sleep "$start"
    # On a busy machine jinxed may need longer; the keys would be lost.
    for _ in $(seq 200); do grep -aq "jyu: ready" "build/$name.serial" 2>/dev/null && break; sleep 0.1; done
    send "$@"
    sleep "${BOOT_WAIT:-1}"; echo "pmemsave 0xb8000 4000 build/$name.vga"
    [ "$vga" = cirrus ] || echo "screendump build/$name.ppm"
    sleep 1; echo "quit"; } |
    # shellcheck disable=SC2086
    # BOOT_REBOOT="": the machine starts again when it is reset.
    # BOOT_CPU: the CPU model; "max" has RDRAND, as PCs since 2012-2015 do.
    timeout "${BOOT_TIMEOUT:-90}" "${run[@]}" qemu-system-x86_64 -cpu "${BOOT_CPU:-max}" "${drives[@]}" ${BOOT_EXTRA:-} \
      "${show[@]}" -serial "file:build/$name.serial" -monitor stdio ${BOOT_REBOOT--no-reboot} >/dev/null 2>&1
}

# The files on the disk tools/build.sh made, and $1 more.
disk_files() { echo $(($(find build/root ! -type d | wc -l) + ${1:-0})); }
disk_mib() { echo $(($(stat -c %s build/arcane-disk.img) >> 20)); }

# sata_disk FILE, nvme_disk FILE: QEMU options for FILE as a SATA disk
# (behind an AHCI controller) or as an NVMe disk.
sata_disk() { echo "-drive if=none,id=sd,format=raw,file=$1 -device ahci,id=ahci -device ide-hd,drive=sd,bus=ahci.0"; }
nvme_disk() { echo "-drive if=none,id=nd,format=raw,file=$1 -device nvme,serial=arcane0,drive=nd"; }

# wake: after "suspend", the monitor wakes it, some times over, for a busy machine.
wake() { echo "until:asleep pause4 mon:system_wakeup pause2 mon:system_wakeup pause4 mon:system_wakeup"; }

# send KEYS...: QEMU monitor commands for boot's keys
send() {
  for k in "$@"; do
    case $k in
      pause*) sleep "${k#pause}" ;;
      # until:TEXT: wait (BOOT_UNTIL seconds at most, or 60) for TEXT on COM1, ':' for spaces, '%' for ':'
      until:*) for _ in $(seq $((${BOOT_UNTIL:-60} * 10))); do grep -aqF -e "$(echo "${k#until:}" | tr ':%' ' :')" -e "jinxed panic" "build/$name.serial" && break; sleep 0.1; done ;;
      # mon:COMMAND:ARGS: a QEMU monitor command, ':' for spaces, ';' between
      # two that must be done at once
      mon:*) echo "${k#mon:}" | tr ':;' ' \n'; sleep 0.15 ;;
      shot:*) echo "screendump build/${k#shot:}.ppm"; sleep 0.5 ;;
      # xshot:NAME: the same with BOOT_VGA=gl, whose screen QEMU has not
      xshot:*) XAUTHORITY=build/xauth DISPLAY=$(xauth -f build/xauth list 2>/dev/null | sed -n '1s/.*unix\(:[0-9]*\).*/\1/p') \
        import -window root "ppm:build/${k#xshot:}.ppm" ;;
      # vga:NAME: the VGA text screen now, in build/NAME.vga
      vga:*) echo "pmemsave 0xb8000 4000 build/${k#vga:}.vga"; sleep 0.3 ;;
      # usb:NAME=HEX: device NAME of tests/usb/devices.py sends this;
      # qmp:EVENT: tests/usb/qmp.py's
      usb:*) echo "${k#usb:}" >> build/usbdev/say; sleep 0.15 ;;
      # vnc:ARGS: tests/graphics/vnc.py's, ':' for spaces; build/NAME.vnc has what it says
      vnc:*) python3 tests/graphics/vnc.py build/vnc.sock $(echo "${k#vnc:}" | tr ':' ' ') >> "build/$name.vnc" 2>&1 ;;
      qmp:*) python3 tests/usb/qmp.py build/qmp.sock "${k#qmp:}" >&2 ;;
      *) echo "sendkey $k"; sleep 0.15 ;;
    esac
  done
}

# keys TEXT...: QEMU key names for each line of TEXT, each followed by Enter
keys() {
  python3 -c '
import sys
names = {" ": "spc", ".": "dot", "/": "slash", "-": "minus", ":": "shift-semicolon", "?": "shift-slash", "=": "equal", "&": "shift-7",
         "+": "shift-equal", "@": "shift-2", ",": "comma", "_": "shift-minus", "\"": "shift-apostrophe",
         "'"'"'": "apostrophe", ">": "shift-dot", "<": "shift-comma", "\\": "backslash",
         "|": "shift-backslash", ";": "semicolon", "*": "shift-8", "$": "shift-4", "%": "shift-5", "!": "shift-1",
         "[": "bracket_left", "]": "bracket_right", "~": "shift-grave_accent", "(": "shift-9", ")": "shift-0", "{": "shift-bracket_left", "}": "shift-bracket_right"}
key = lambda c: names.get(c, "shift-" + c.lower() if c.isupper() else c)
print(" ".join(" ".join(key(c) for c in line) + " ret" for line in sys.argv[1:]))' "$@"
}

# screen_has NAME TEXT: some row of the screen is exactly TEXT
screen_has() {
  if python3 -c 'import sys; d=open(sys.argv[1],"rb").read(); rows=[bytes(d[r*160+i] for i in range(0,160,2)).decode("cp437").rstrip() for r in range(25)]; sys.exit(0 if sys.argv[2] in rows else 1)' "build/$1.vga" "$2" 2>/dev/null
  then echo "PASS [$1] screen has '$2'"
  else echo "FAIL [$1] screen lacks '$2'"; ok=0; fi
}

# screen_starts NAME TEXT
screen_starts() {
  local got
  got=$(python3 -c 'import sys; d=open(sys.argv[1],"rb").read(); n=int(sys.argv[2]); print(bytes(d[i] for i in range(0,2*n,2)).decode("ascii","replace"))' "build/$1.vga" "${#2}" 2>/dev/null)
  if [ "$got" = "$2" ]; then echo "PASS [$1] screen starts with '$2'"
  else echo "FAIL [$1] screen starts with '$got', expected '$2'"; ok=0; fi
}

# serial_has NAME TEXT
serial_has() {
  if grep -qF -- "$2" "build/$1.serial" 2>/dev/null; then echo "PASS [$1] serial has '$2'"
  else echo "FAIL [$1] serial lacks '$2'"; ok=0; fi
}

# count NAME TEST N OTHER WHAT
count() { if [ "$3" "$2" "$4" ]; then echo "PASS [$1] $5: $3"; else echo "FAIL [$1] $5: $3, not $2 $4"; ok=0; fi; }

# serial_lacks NAME PATTERN
serial_lacks() {
  if grep -qae "$2" "build/$1.serial"; then echo "FAIL [$1] serial has '$2'"; ok=0
  else echo "PASS [$1] serial lacks '$2'"; fi
}

# mouse STEPS...: steps for boot. "X,Y" moves the pointer there (it starts
# at the middle of the screen, 640,400), "click", "dclick", "down", "up";
# anything else is passed on.
mouse() {
  python3 -c '
import sys
x, y, out = 640, 400, []
for a in sys.argv[1:]:
    if "," in a:
        nx, ny = map(int, a.split(","))
        # Long moves go in steps: QEMU loses some of a PS/2 move past 255.
        steps = max(1, (max(abs(nx - x), abs(ny - y)) + 199) // 200)
        for k in range(1, steps + 1):
            sx, sy = x + (nx - x) * k // steps, y + (ny - y) * k // steps
            px, py = x + (nx - x) * (k - 1) // steps, y + (ny - y) * (k - 1) // steps
            out.append(f"mon:mouse_move:{sx - px}:{sy - py}")
        x, y = nx, ny
    elif a == "down": out.append("mon:mouse_button:1")
    elif a == "up": out.append("mon:mouse_button:0")
    elif a == "click": out += ["mon:mouse_button:1", "mon:mouse_button:0", "pause1"]
    elif a == "rclick": out += ["mon:mouse_button:2", "mon:mouse_button:0", "pause1"]
    elif a == "dclick": out += ["mon:mouse_button:1", "mon:mouse_button:0"] * 2 + ["pause1"]
    else: out.append(a)
print(" ".join(out))' "$@"
}

# pixel SHOT X Y COLOUR [not]: the pixel of build/SHOT.ppm at X,Y is (or is
# not) COLOUR (rrggbb)
pixel() {
  if python3 -c '
import sys
from PIL import Image
p = Image.open(sys.argv[1]).convert("RGB").getpixel((int(sys.argv[2]), int(sys.argv[3])))
got = "%02x%02x%02x" % p
want = sys.argv[4]
sys.exit(0 if (got == want) != (sys.argv[5:] == ["not"]) else 1)' "build/$1.ppm" "$2" "$3" "$4" "${5:-}" 2>/dev/null
  then echo "PASS [$1] pixel $2,$3 ${5:+not }$4"
  else echo "FAIL [$1] pixel $2,$3 should ${5:+not }be $4"; ok=0; fi
}

# shot_size SHOT W H: build/SHOT.ppm is that large
shot_size() {
  if [ "$(sed -n 2p "build/$1.ppm" 2>/dev/null)" = "$2 $3" ]; then echo "PASS [$1] $2x$3"
  else echo "FAIL [$1] should be $2x$3"; ok=0; fi
}

# pixel_near NAME X Y RRGGBB: within 24 of each channel (pictures, JPEG)
pixel_near() {
  if python3 -c '
import sys
from PIL import Image
p = Image.open(sys.argv[1]).convert("RGB").getpixel((int(sys.argv[2]), int(sys.argv[3])))
w = bytes.fromhex(sys.argv[4])
sys.exit(0 if all(abs(a - b) <= 24 for a, b in zip(p, w)) else 1)' "build/$1.ppm" "$2" "$3" "$4" 2>/dev/null
  then echo "PASS [$1] pixel $2,$3 near $4"
  else echo "FAIL [$1] pixel $2,$3 should be near $4"; ok=0; fi
}

# colours_in SHOT X Y W H RRGGBB...: every colour shows somewhere in that
# part of build/SHOT.ppm (arcane's pictures in two colours)
colours_in() {
  local shot=$1 x=$2 y=$3 w=$4 h=$5; shift 5
  if python3 -c '
import sys
from PIL import Image
x, y, w, h = map(int, sys.argv[2:6])
seen = set(Image.open(sys.argv[1]).convert("RGB").crop((x, y, x + w, y + h)).getdata())
sys.exit(0 if all(tuple(bytes.fromhex(c)) in seen for c in sys.argv[6:]) else 1)' "build/$shot.ppm" "$x" "$y" "$w" "$h" "$@" 2>/dev/null
  then echo "PASS [$shot] $* in ${w}x$h at $x,$y"
  else echo "FAIL [$shot] not all of $* in ${w}x$h at $x,$y"; ok=0; fi
}

# same_box SHOT SHOT X Y W H [not]: that part of the two is (or is not) the
# same
same_box() {
  if python3 -c '
import sys
from PIL import Image
x, y, w, h = map(int, sys.argv[3:7])
a, b = (Image.open(f"build/{n}.ppm").convert("RGB").crop((x, y, x + w, y + h)).tobytes() for n in sys.argv[1:3])
sys.exit(0 if (a == b) != (sys.argv[7:] == ["not"]) else 1)' "$@" 2>/dev/null
  then echo "PASS [$1] ${7:+not }as $2 in $5x$6 at $3,$4"
  else echo "FAIL [$1] should ${7:+not }be as $2 in $5x$6 at $3,$4"; ok=0; fi
}

# off NAME: QEMU ended by itself (no picture build/NAME.ppm after it)
off() {
  if [ ! -e "build/$1.ppm" ]; then echo "PASS [$1] the machine stopped"
  else echo "FAIL [$1] the machine is still on"; ok=0; fi
}

tools/build.sh >/dev/null || { echo "FAIL: build"; exit 1; }
boot build/arcane.img normal
screen_starts normal "arcane"
serial_has normal "arcane 0.1"
serial_has normal "idt: on"
serial_has normal "paging: on"
serial_has normal "free frames"
serial_has normal "programs: on"
serial_has normal "disk: $(disk_mib) MiB, $(disk_files) files"
serial_has normal "hajime: no service started at boot"
serial_has normal "sound: no sound card"
serial_has normal " at once, 4 ms turns)"
serial_has normal "jyu: ready"
serial_has normal "screen: text 80x25"
if grep -q "jinxed panic" build/normal.serial 2>/dev/null; then echo "FAIL [normal] unexpected panic"; ok=0; fi

IMG=build/arcane-panic.img JINXED_FEATURES=panic-test tools/build.sh >/dev/null || { echo "FAIL: panic build"; exit 1; }
boot build/arcane-panic.img panic
screen_starts panic "jinxed panic"
serial_has panic "jinxed panic"
serial_has panic "exception: page fault"
serial_has panic "cr2:       0x0"
# A panic on the desktop: the same text, white on a red screen.
BOOT_VGA=std boot build/arcane-panic.img panic-gfx
serial_has panic-gfx "jinxed panic"
pixel panic-gfx 5 5 aa2020
pixel panic-gfx 330 205 ffffff

# graphics: the desktop (QEMU std VGA). The jyu window is at 300,57, its
# close button at 945..961,62..78; the menu (448 high) starts at y=316.
# Then a program's window (winbad), and paint from the menu: its window
# content is at 193,148 (320x240), its close button at 493..509,127..143.
rm -rf build/graphics-root && cp -r build/root build/graphics-root
cp tests/pictures/* build/graphics-root/arcane/home/pictures/
build/jxrun build/jlc3.jx tests/graphics/winbad.jl build/graphics-root/arcane/system/programs/winbad.jx
build/jxrun build/jlc3.jx tests/graphics/late.jl build/graphics-root/arcane/system/programs/late.jx
rm -f build/graphics-disk.img
jfs/target/release/mkjfs build/graphics-disk.img build/graphics-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/graphics-disk.img boot build/arcane.img graphics shot:g-start $(keys "ls") \
  $(mouse 40,780 click shot:g-menu 900,300 click shot:g-closed-menu \
    500,70 down 350,170 up pause1 shot:g-moved \
    803,170 click shot:g-gone 40,780 click 100,462 click pause1 shot:g-back \
    $(keys "run winbad") pause1 \
    40,780 click 100,494 click pause3 353,268 click 360,268 down 380,280 up pause1 shot:g-paint \
    501,135 click pause1 shot:g-paint-closed \
    $(keys "go late") pause5 shot:g-late $(keys "where"))
serial_has graphics "screen: 1280x800"
serial_has graphics "mouse: PS/2"
serial_has graphics ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
pixel g-start 640 790 161020
pixel g-start 640 764 54486a
pixel g-start 40 763 48b4dc
pixel g-start 300 57 54486a
# The wallpaper: arcane's logo and cables in rose and sand on near-black.
colours_in g-start 970 0 310 760 232323 48b4dc c9b98f
pixel g-start 100 600 232323
pixel g-menu 200 319 161020
pixel g-menu 599 500 54486a
pixel g-closed-menu 200 319 161020 not
pixel g-moved 150 157 54486a
pixel g-moved 300 57 54486a not
pixel g-gone 400 300 000000 not
pixel g-gone 150 157 54486a not
pixel g-back 300 57 54486a
pixel g-back 400 300 000000
for line in "draw-before -1" "too-small -1" "too-wide -1" "too-high -1" "negative -1" "narrow -1" "jyu-title -1" "ok 0" "second -1" \
  "short -1" "full 0" "event 0" "winbad done"; do
  serial_has graphics "$line"
done
pixel g-paint 353 268 000000
pixel g-paint 370 274 000000
pixel g-paint 400 200 ffffff
pixel g-paint 192 122 54486a
serial_has graphics "paint done"
pixel g-paint-closed 400 200 ffffff not
# A window opened 3.5 s after its program started goes behind jyu.
serial_has graphics "late window 0"
pixel g-late 312 70 48b4dc
serial_has graphics "jsh> where"
if grep -q "jinxed panic" build/graphics.serial 2>/dev/null; then echo "FAIL [graphics] unexpected panic"; ok=0; fi

# power: the menu's shut down turns the machine off by ACPI, with its
# tables found by the BIOS way (two chipsets) and given by UEFI, and
# restart restarts it (QEMU then stops).
rm -f build/power-*.ppm
# shellcheck disable=SC2046
BOOT_VGA=std boot build/arcane.img power-pc $(mouse 40,780 click 326,738 click pause4 shot:power-pc-on)
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_EXTRA="-machine q35" BOOT_DISK=none boot build/arcane.img power-q35 $(mouse 40,780 click 326,738 click pause4 shot:power-q35-on)
# shellcheck disable=SC2046
BOOT_EFI=fat BOOT_VGA=std boot build/arcane.img power-uefi $(mouse 1008,163 click pause1 40,780 click 326,738 click pause4 shot:power-uefi-on)
for how in pc q35 uefi; do
  serial_has "power-$how" "power: off, by ACPI"
  if grep -q "by the emulators" "build/power-$how.serial"; then echo "FAIL [power-$how] ACPI did not turn it off"; ok=0
  else echo "PASS [power-$how] ACPI was enough"; fi
  off "power-$how-on"
done
# shellcheck disable=SC2046
BOOT_VGA=std boot build/arcane.img power-restart $(mouse 40,780 click 210,738 click pause4 shot:power-restart-on)
serial_has power-restart "power: restart"
off power-restart-on

# glass: the desktop as it comes, in liquid glass: the bar along the top, the
# dock, jyu's window over the wallpaper. The rose opens the menu, the dock
# starts settings, a window is dragged by its title and closed by its red
# button; the settings go to the flat look and back.
rm -rf build/glass-root && cp -r build/root build/glass-root && rm build/glass-root/arcane/system/appearance.txt
rm -f build/glass-disk.img
jfs/target/release/mkjfs build/glass-disk.img build/glass-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/glass-disk.img boot build/arcane.img glass pause2 shot:gl-start $(keys "ls") pause1 \
  $(mouse 40,14 click pause1 shot:gl-menu 900,400 click pause1 785,755 pause1 shot:gl-tip click pause2 shot:gl-settings \
    668,495 click pause3 shot:gl-flat 668,508 pause1 580,475 click pause3 shot:gl-again 640,72 down 700,142 up pause1 shot:gl-moved 271,143 click pause1 shot:gl-closed)
serial_has glass "wallpaper: /arcane/system/wallpaper.jpg (1920x1200)"
serial_has glass "settings: open"
# The terminal's black square in the dock, and the wallpaper round jyu.
pixel_near gl-start 495 765 232323
pixel gl-start 640 790 161020 not
same_box gl-start gl-menu 20 60 370 400 not
same_box gl-start gl-closed 20 200 100 400
same_box gl-settings gl-moved 200 100 40 40 not
pixel gl-settings 210 73 ff5f57
pixel gl-flat 640 790 161020
pixel gl-again 640 790 161020 not
pixel gl-moved 270 143 ff5f57
pixel gl-closed 270 143 ff5f57 not
# files as icons: small copies of the pictures, the switch in the toolbar and
# Ctrl+G, and the next window is as this one was. "go settings" opens them.
# Then the control centre: by its button (louder, notifications silent) and by
# Super+A and the keys (the screenshot, taken without the panel).
mkdir -p build/glass-root/arcane/home/pictures
python3 - build/glass-root/arcane/home/pictures <<'PY'
import sys
from PIL import Image
Image.new("RGB", (300, 200), (230, 40, 40)).save(sys.argv[1] + "/a red one with a very long name indeed, longer than two lines.png")
Image.new("RGB", (5000, 3000), (40, 230, 40)).save(sys.argv[1] + "/b.png")
PY
rm -f build/glass-disk.img
jfs/target/release/mkjfs build/glass-disk.img build/glass-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/glass-disk.img boot build/arcane.img glass-files \
  $(keys "go files /arcane/home/pictures") pause4 shot:gf-list $(mouse 1019,133 click pause3 shot:gf-grid right pause1 shot:gf-next \
    213,96 click pause1) $(keys "go files /arcane/home/pictures") pause4 shot:gf-again ctrl-g pause2 shot:gf-back
pixel_near gf-grid 434 199 e62828
same_box gf-grid gf-next 384 160 100 90 not
pixel_near gf-again 434 199 e62828
pixel gf-back 434 199 e62828 not
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/glass-disk.img boot build/arcane.img glass-control \
  $(mouse 1067,14 click pause1 shot:gc-open 1050,91 click 980,151 click pause1 shot:gc-set) esc pause1 shot:gc-closed \
  meta_l-a pause1 down down ret until:screen-20 pause2 shot:gc-shot $(keys "ls /arcane/home/pictures" "go settings") pause3
pixel gc-open 720 60 "$(python3 -c 'from PIL import Image; print("%02x%02x%02x" % Image.open("build/gc-closed.ppm").convert("RGB").getpixel((720, 60)))')" not
same_box gc-open gc-set 750 70 300 40 not
same_box gc-open gc-set 895 130 170 45 not
# (above the lines of text that move when jyu has one more)
same_box gc-shot gc-closed 690 60 380 140
serial_has glass-control "screen-20"
serial_has glass-control "settings: open"
if grep -q "jinxed panic\|crashed\|^glass: " build/glass.serial build/glass-files.serial build/glass-control.serial 2>/dev/null; then
  echo "FAIL [glass] a panic or no glass"; ok=0; fi

# comfort: a command line longer than its row; jyu's past with Page Up and
# the wheel, on VGA text and in its window; Alt+Tab between jyu and the
# settings; Print Screen, whose file on the disk is the screen as it was, in
# a pictures folder made again.
long=$(python3 -c 'print("ab" * 60)')
# shellcheck disable=SC2046
boot build/arcane.img past $(keys "help" "help" "echo $long") vga:past-end pgup pgup pgup pgup pgup pgup vga:past-up pgdn pgdn pgdn pgdn pgdn pgdn vga:past-down \
  pgup y vga:past-key
serial_has past "jsh> echo $long"
if tr -d '\r' <build/past.serial | grep -qx "$long"; then echo "PASS [past] a line of 125 characters was run whole"
else echo "FAIL [past] a long line was cut"; ok=0; fi
screen_has past-up "jyu: ready - type help"
if cmp -s build/past-end.vga build/past-down.vga; then echo "PASS [past] Page Down comes back to the end"
else echo "FAIL [past] Page Down does not come back to the end"; ok=0; fi
screen_has past-key "jsh> y"
cp build/arcane-disk.img build/comfort-disk.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/comfort-disk.img boot build/arcane.img comfort $(keys "rm -rf pictures" "help" "help") pause1 shot:c-end pgup pause0.5 shot:c-up \
  spc backspace pause0.5 shot:c-key $(mouse 640,300 mon:mouse_move:0:0:1 pause0.5 shot:c-wheel mon:mouse_move:0:0:-1 pause0.5 shot:c-wheel-back \
    302,782 click pause1 shot:c-settings alt-tab pause0.5 shot:c-tab alt-tab pause0.5 shot:c-tab2) \
  shot:c-screen print pause3 alt-tab $(keys "ls pictures")
# (the pointer is left of that part of the window)
same_box c-end c-up 700 100 240 300 not
same_box c-end c-key 700 100 240 380
same_box c-end c-wheel 700 100 240 300 not
same_box c-end c-wheel-back 700 100 240 380
pixel c-settings 200 84 48b4dc
pixel c-settings 310 69 48b4dc not
pixel c-tab 310 69 48b4dc
pixel c-tab 200 84 48b4dc not
pixel c-tab2 200 84 48b4dc
serial_has comfort "screenshot: /arcane/home/pictures/screen-2"
if python3 -c '
import io, re, sys
from PIL import Image
disk, shot = open(sys.argv[1], "rb").read(), Image.open(sys.argv[2]).convert("RGB")
w, h = shot.size
at = disk.index(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" + w.to_bytes(4, "big") + h.to_bytes(4, "big"))
file = Image.open(io.BytesIO(disk[at:])).convert("RGB")
# The clock may have moved on; the pointer is not in the file.
box = (0, 0, w, 740)
sys.exit(0 if file.size == (w, h) and file.crop(box).tobytes() == shot.crop(box).tobytes() else 1)' build/comfort-disk.img build/c-screen.ppm
then echo "PASS [comfort] the file is the screen"
else echo "FAIL [comfort] the file is not the screen"; ok=0; fi
if grep -A1 "^jsh> ls pictures" build/comfort.serial | grep -qE "screen-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}.png"; then echo "PASS [comfort] ls shows the picture"
else echo "FAIL [comfort] ls does not show the picture"; ok=0; fi
for f in past comfort; do
  if grep -q "jinxed panic" "build/$f.serial" 2>/dev/null; then echo "FAIL [$f] unexpected panic"; ok=0; fi
done

# rust: rhello, a Rust program (apps/rhello on jrt), in a window: its
# content is at 193,148 (320x200). Keys (a, Escape, Page Up, Page Down),
# a move, a click and its release, a drag, the wheel both ways, then q.
# Then 200 MiB taken and freed 1 MiB at a time (jinxed's heap is 64 MiB), a
# panic, what jinxed must refuse, and an jinx-lang program still runs. The
# arcane menu's tabi starts tabi.
python3 tools/test-make-jx.py || ok=0
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img rust $(keys "run rhello") pause2 a esc pgup pgdn \
  $(mouse 203,168 pause1 click 208,170 down 213,178 up pause1 mon:mouse_move:0:0:1 pause1 mon:mouse_move:0:0:-1 pause1 \
    shot:rust-window q pause1 $(keys "run rhello alloc") pause5 $(keys "run rhello panic" "run rhello guard" "run count") \
    40,780 click 100,558 click pause10 shot:rust-menu)
serial_has rust "mouse: PS/2 with a wheel"
for line in "rhello: window 320x200" "rhello: key 97" "rhello: key 27" "rhello: key 262" "rhello: key 263" \
  "rhello: move 10 20" "rhello: click 10 20" "rhello: release 10 20" "rhello: click 15 22" "rhello: drag 20 30" \
  "rhello: release 20 30" "rhello: wheel -1" "rhello: wheel 1" "rhello: key 113" "rhello: alloc ok" "rhello: guard ok" \
  "panic: rhello: asked to panic at rhello/src/main.rs:" "1 4 9 16 25"; do
  serial_has rust "$line"
done
pixel rust-window 193 148 000040
pixel rust-window 512 347 fefd40
pixel rust-window 203 168 ffffff
if grep -qE "^tabi: [0-9]+ blocker rules" build/rust.serial; then echo "PASS [rust] the arcane menu started tabi"
else echo "FAIL [rust] the arcane menu did not start tabi"; ok=0; fi
if grep -q "jinxed panic" build/rust.serial 2>/dev/null; then echo "FAIL [rust] unexpected panic"; ok=0; fi

# taskbar: unpin paint from its launcher's right-click menu, then the
# taskbar's own menu, edit mode: rounded corners, the top edge, done. The
# settings are in /arcane/system/taskbar.txt and stay after a restart.
cp build/graphics-disk.img build/taskbar-disk.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/taskbar-disk.img boot build/arcane.img taskbar \
  $(mouse 188,782 rclick shot:tb-popup 250,745 click pause1 shot:tb-unpinned \
    600,782 rclick 650,718 click pause1 shot:tb-edit 574,690 click 574,504 click pause1 shot:tb-edit-top \
    898,326 click pause1 shot:tb-top 700,400) $(keys "cat /arcane/system/taskbar.txt")
pixel tb-popup 175 700 161020
pixel tb-popup 170 700 54486a
pixel tb-unpinned 175 700 161020 not
pixel tb-edit 640 764 48b4dc
pixel tb-edit 600 450 48b4dc
pixel tb-edit-top 640 35 48b4dc
pixel tb-top 640 10 161020
pixel tb-top 640 35 54486a
pixel tb-top 640 790 161020 not
pixel tb-top 1279 35 54486a not
for line in "edge top" "corners rounded" "pinned jyu files edit browser settings"; do
  serial_has taskbar "$line"
done
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/taskbar-disk.img boot build/arcane.img taskbar2 shot:tb-again \
  $(mouse 600,18 rclick 650,78 click 498,96 click pause1 898,740 click 112,782 pause1 rclick 200,709 pause1 shot:tb-round-popup)
pixel tb-again 640 10 161020
pixel tb-again 640 35 54486a
pixel tb-again 320 93 54486a
pixel tb-again 300 93 54486a not
pixel tb-round-popup 640 764 54486a
pixel tb-round-popup 150 639 54486a
pixel tb-round-popup 94 639 54486a not
pixel tb-round-popup 300 709 2c2140

# files-app: text selected in jyu is copied and pasted (Ctrl+Shift+C, V).
# Then files from the arcane menu: a folder made, a file copied into it and
# renamed, one put in the bin, a sound opened with music, arcane's own folder refused. jsh sees
# it, and the path files copied is pasted in jyu.
cp build/arcane-disk.img build/files-app-disk.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/files-app-disk.img boot build/arcane.img files-app \
  $(mouse 315,116 down 370,116 462,116 up pause1 shot:fa-select ctrl-shift-c e c h o spc x ctrl-shift-v ret \
    40,780 click 100,430 click pause3 shot:fa-open \
    ctrl-n $(keys "m41") pause2 n o ctrl-c pause2 m ret pause1 ctrl-v pause2 ctrl-r $(keys "notes-41") pause1 shot:fa-copied \
    backspace pause2 w e ctrl-c ctrl-v pause2 delete pause2 shot:fa-delete \
    c h ret pause3 shot:fa-music alt-tab pause1 w e ctrl-c pause1 shot:fa-work \
    259,390 click pause1 ctrl-n $(keys "evil") pause1 shot:fa-refused 1140,134 click pause1) alt-tab pause1 \
  c a t spc ctrl-shift-v ret $(keys "ls m41" "ls /arcane/system" "ls" "ls .bin" "tasks")
serial_has files-app "xarcane 0.1 - jinxed"
pixel fa-select 340 110 a99ac4
serial_has files-app "Welcome to arcane 0.1."
serial_has files-app "notes-41.txt"
serial_has files-app "welcome 2.txt"
if grep -qE "^ *[0-9]+ .* music$" build/files-app.serial; then echo "PASS [files-app] music opened the sound"
else echo "FAIL [files-app] music did not open"; ok=0; fi
serial_has files-app ".bin/  .files/  .tabi/  chime.wav  documents/  downloads/  m41/  notes.txt"
# The grid of icons and the control centre in the flat look.
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/files-app-disk.img boot build/arcane.img files-grid \
  $(keys "go files") pause4 shot:fc-list ctrl-g pause2 right down pause1 shot:fc-grid meta_l-a pause1 shot:fc-control
same_box fc-list fc-grid 400 150 300 200 not
same_box fc-control fc-grid 800 500 300 200 not
if grep -q "jinxed panic\|crashed" build/files-grid.serial; then echo "FAIL [files-grid] unexpected panic"; ok=0; fi
if grep -q "evil" build/files-app.serial; then echo "FAIL [files-app] files wrote in /arcane/system"; ok=0
else echo "PASS [files-app] files cannot write in /arcane/system"; fi
if grep -q "jinxed panic" build/files-app.serial 2>/dev/null; then echo "FAIL [files-app] unexpected panic"; ok=0; fi

# files-bin: in glass, a file thrown in the bin by its key, the rows in the
# order of their sizes, then the bin and the file put back; two chosen with
# Ctrl and thrown together.
rm -rf build/desk-root && cp -r build/root build/desk-root
echo "style glass" > build/desk-root/arcane/system/appearance.txt
rm -f build/desk.img && jfs/target/release/mkjfs build/desk.img build/desk-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/desk.img boot build/arcane.img files-bin $(keys "go files") pause4 shot:fb-list \
  w e delete pause2 shot:fb-thrown $(mouse 775,166 click pause1 shot:fb-sorted 260,415 click pause2 shot:fb-bin f2 pause2 shot:fb-back \
    260,205 click pause2 450,269 click mon:sendkey:ctrl:3000 450,321 click shot:fb-two pause3) delete pause2 \
  alt-tab pause1 $(keys "ls .bin" "cat welcome.txt")
same_box fb-list fb-thrown 420 255 460 90 not
same_box fb-thrown fb-sorted 411 262 80 40 not
serial_has files-bin "Welcome to arcane 0.1."
serial_has files-bin "chime.wav  notes.txt"

# desk: files dragged from files, in both looks: to a folder, to edit's window,
# to a program that hears nothing of it before the drop, to the dock; Escape
# leaves everything as it is.
for look in "" classic; do
  n=desk${look:+-$look}
  # The rows of downloads, notes.txt and welcome.txt, and edit in the dock.
  if [ -z "$look" ]; then down=217 notes=295 welcome=321 edit=640,757; else down=267 notes=345 welcome=371 edit=226,782; fi
  rm -rf build/desk-root && cp -r build/root build/desk-root
  echo "style ${look:-glass}" > build/desk-root/arcane/system/appearance.txt
  rm -f build/desk.img && jfs/target/release/mkjfs build/desk.img build/desk-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/desk.img boot build/arcane.img "$n" $(keys "go rhello") pause3 alt-tab pause1 \
    $(keys "go files") pause4 "shot:$n-files" \
    $(mouse 600,$welcome down 620,300 600,$down pause1 "shot:$n-over" esc pause1 "shot:$n-escaped" up \
      600,$notes down 620,300 600,$down up pause1 600,$notes down 400,330 210,300 pause1 "shot:$n-out" up pause1 \
      600,$notes down 620,500 $edit pause1 "shot:$n-dock" up pause4 "shot:$n-edit" 700,66 click) $(keys "ls downloads")
  same_box "$n-over" "$n-files" 600 $((down + 10)) 60 60 not
  same_box "$n-escaped" "$n-files" 620 $((down + 20)) 60 60
  serial_has "$n" "notes.txt"
  serial_has "$n" 'Some("/arcane/home/welcome.txt") None'
  serial_lacks "$n" "over.*Some"
  if grep -q "jinxed panic\|crashed" "build/$n.serial"; then echo "FAIL [$n] unexpected panic"; ok=0; fi
done

# desktops: files goes to the second desktop with the user, who comes back to
# the first; all windows at once, where a window of the other one is chosen;
# nothing of it on the locked screen.
for look in "" classic; do
  n=desktops${look:+-$look}
  rm -rf build/desk-root && cp -r build/root build/desk-root
  echo "style ${look:-glass}" > build/desk-root/arcane/system/appearance.txt
  rm -f build/desk.img && jfs/target/release/mkjfs build/desk.img build/desk-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/desk.img boot build/arcane.img "$n" $(keys "go calc") pause3 alt-tab pause1 "shot:$n-one" \
    $(keys "go files") pause4 meta_l-shift-2 pause1 "shot:$n-two" meta_l-1 pause1 $(keys "echo back") "shot:$n-back" \
    meta_l-tab pause2 "shot:$n-all" $(keys "echo lost") pause1 \
    meta_l-3 pause1 "shot:$n-empty" meta_l-tab pause2 $(mouse 660,410 60,410 click pause1 "shot:$n-out") meta_l-1 pause1 $(keys "echo last")
  serial_has "$n" "jsh> echo last"
  serial_lacks "$n" "echo lost"
  same_box "$n-one" "$n-two" 320 100 600 300 not
  same_box "$n-empty" "$n-out" 0 450 1000 350
  if grep -q "jinxed panic\|crashed" "build/$n.serial"; then echo "FAIL [$n] unexpected panic"; ok=0; fi
done

# snap: files in the left half by keys, then dragged by its title to the
# upper right corner (a preview shows) and off it again.
for look in "" classic; do
  n=snap${look:+-$look}
  if [ -z "$look" ]; then title=90; else title=135; fi
  rm -rf build/desk-root && cp -r build/root build/desk-root
  echo "style ${look:-glass}" > build/desk-root/arcane/system/appearance.txt
  rm -f build/desk.img && jfs/target/release/mkjfs build/desk.img build/desk-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/desk.img boot build/arcane.img "$n" $(keys "go files") pause4 "shot:$n-before" \
    $(mouse 500,$title down 700,300 1279,20 pause1 "shot:$n-preview" up pause2 "shot:$n-quarter") \
    meta_l-left pause2 "shot:$n-left" meta_l-down pause2 meta_l-down pause2 "shot:$n-low" meta_l-down pause2 "shot:$n-back"
  same_box "$n-before" "$n-preview" 700 200 300 100 not
  same_box "$n-preview" "$n-quarter" 700 200 300 100 not
  same_box "$n-quarter" "$n-low" 100 450 300 200 not
  same_box "$n-before" "$n-back" 260 430 340 260
  if grep -q "jinxed panic\|crashed" "build/$n.serial"; then echo "FAIL [$n] unexpected panic"; ok=0; fi
done

# paint: what is drawn and not saved is there after the power is cut; saved,
# it is a picture and nothing more is kept.
cp build/arcane-disk.img build/paint-disk.img
menu_paint="40,780 click 100,494 click pause3"
# shellcheck disable=SC2046,SC2086
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/paint-disk.img boot build/arcane.img paint-cut \
  $(mouse $menu_paint 353,268 click 360,268 down 380,280 up pause1) pause8 shot:paint-drawn
# shellcheck disable=SC2046,SC2086
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/paint-disk.img boot build/arcane.img paint-back \
  $(mouse $menu_paint) shot:paint-again pause6 ctrl-s pause2 q pause2 $(keys "ls .paint" "ls pictures" "echo listed")
pixel paint-drawn 370 274 000000
pixel paint-again 370 274 000000
pixel paint-again 400 200 ffffff
serial_has paint-back "drawing.png"
if grep -q "unsaved" build/paint-back.serial; then echo "FAIL [paint] the kept drawing stayed after saving"; ok=0; else echo "PASS [paint] nothing is kept after saving"; fi

# find: Super+Space opens the search: a file in edit, a page of the settings,
# a sum copied for jsh, a program; again, it goes. Also from the menu, and
# letters typed in the menu while the search is open.
for look in "" classic; do
  n=find${look:+-$look}
  rm -rf build/desk-root && cp -r build/root build/desk-root
  echo "style ${look:-glass}" > build/desk-root/arcane/system/appearance.txt
  rm -f build/desk.img && jfs/target/release/mkjfs build/desk.img build/desk-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/desk.img boot build/arcane.img "$n" pause4 "shot:$n-none" meta_l-spc pause3 "shot:$n-empty" meta_l-spc pause1 "shot:$n-gone" \
    meta_l-spc pause3 n o t pause1 "shot:$n-names" ret pause4 "shot:$n-edit" \
    meta_l-spc pause3 meta_l pause1 d i s p l a y pause3 ret pause3 "shot:$n-page" \
    meta_l pause1 meta_l-spc pause3 2 shift-8 2 1 pause1 "shot:$n-sum" ret pause1 meta_l-spc pause3 j y u ret pause2 e c h o spc ctrl-shift-v ret pause1 \
    meta_l-spc pause3 c a l c ret pause4 "shot:$n-calc"
  same_box "$n-none" "$n-empty" 320 200 600 200 not
  same_box "$n-none" "$n-gone" 0 100 1000 600
  same_box "$n-names" "$n-edit" 320 200 600 200 not
  serial_has "$n" "settings: open"
  serial_has "$n" "jsh> echo 42"
  same_box "$n-sum" "$n-calc" 320 200 600 200 not
  if grep -q "jinxed panic\|crashed" "build/$n.serial"; then echo "FAIL [$n] unexpected panic"; ok=0; fi
done

# edit-view: the text editor from the taskbar: lines typed, one chosen with
# Shift, cut and pasted twice, one undone, saved under a name; what is not
# saved comes back after a restart. Then a picture opened from files, the
# next one, turned.
cp build/graphics-disk.img build/edit-disk.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/edit-disk.img boot build/arcane.img edit-view \
  $(mouse 226,782 click pause3 shift-o n e ret t w o ret up shift-down ctrl-x ctrl-v ctrl-v ctrl-z ctrl-s pause1 \
    t ret pause1 t h r e e pause6 shot:ed-typed \
    150,782 click pause3 290,345 click pause1 d ret pause4 shot:vw-first right pause4 shot:vw-next r pause3 shot:vw-turned)
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/edit-disk.img boot build/arcane.img edit-kept \
  $(keys "cd documents" "cat t.txt" "ls" "go edit t.txt") pause3 shot:ed-kept
pixel vw-first 648 314 e8331c
pixel_near vw-next 914 474 ffc478
pixel_near vw-turned 710 502 ffc478
serial_has edit-kept "One"
serial_has edit-kept "t.txt.unsaved"
for s in edit-view edit-kept; do
  if grep -q "jinxed panic\|crashed" "build/$s.serial" 2>/dev/null; then echo "FAIL [$s] unexpected panic"; ok=0; fi
done

# full: jyu fills the screen with two clicks on its title, more columns and
# rows for jsh and for Linux programs; edit with its button; both come back.
cp build/graphics-disk.img build/full-disk.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/full-disk.img boot build/arcane.img full \
  $(mouse 600,70 dclick l s ret pause1 shot:full-jyu 600,12 dclick shot:full-back \
    226,782 click pause3 1022,135 click pause1 h i pause1 shot:full-edit 1248,13 click pause1 shot:full-less)
# The terminal's own corner, then the room its window had.
pixel full-jyu 40 700 000000
pixel full-jyu 200 13 1a1426
pixel full-back 40 700 232323
pixel full-back 340 205 000000
# The editor from one side of the screen to the other, then as it was.
pixel full-edit 1100 10 1a1426
pixel full-edit 200 13 1a1426
pixel full-less 100 700 232323
pixel full-less 230 135 1a1426
for s in full; do
  if grep -q "jinxed panic\|crashed" "build/$s.serial" 2>/dev/null; then echo "FAIL [$s] unexpected panic"; ok=0; fi
done

# settings: the launcher opens the window (content at 190,97, 900x594).
# The accent goes blue, the wallpaper becomes a picture from
# /arcane/home/pictures, the taskbar goes to the top and back; then the
# drivers, sound and about pages, and the clock from the network is turned
# off. The look stays after a restart.
cp build/graphics-disk.img build/settings-disk.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/settings-disk.img boot build/arcane.img settings \
  $(mouse 302,782 click pause1 shot:set-appearance 736,207 click pause1 shot:set-blue \
    931,407 click pause3 shot:set-picture 290,185 click pause1 680,200 click pause1 shot:set-taskbar \
    596,200 click pause1 290,345 click pause1 shot:set-drivers 290,249 click pause1 shot:set-sound \
    290,537 click pause1 shot:set-about 290,441 click pause1 572,288 click pause1 shot:set-clock) $(keys "where")
serial_has settings "settings: open"
if grep -q "jsh> where" build/settings.serial; then echo "FAIL [settings] jsh ran a line typed at the settings window"; ok=0
else echo "PASS [settings] what is typed at the settings window is not run"; fi
serial_has settings "settings: clock from the network off"
serial_has settings "settings: accent 3a7bd5, wallpaper arcane"
serial_has settings "wallpaper: /arcane/home/pictures/dusk.jpg (1280x800)"
serial_has settings "settings: accent 3a7bd5, wallpaper /arcane/home/pictures/dusk.jpg"
pixel set-appearance 190 97 161020
pixel set-appearance 210 140 a99ac4
pixel set-appearance 200 84 48b4dc
pixel set-blue 200 84 3a7bd5
# The wallpaper follows the accent: blue in place of rose.
colours_in set-blue 1150 0 130 700 232323 3a7bd5 c9b98f
pixel_near set-picture 100 560 de7a48
pixel set-taskbar 640 10 161020
pixel set-taskbar 640 35 54486a
pixel set-drivers 640 790 161020
pixel set-drivers 210 333 a99ac4
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/settings-disk.img boot build/arcane.img settings2 shot:set-again
serial_has settings2 "wallpaper: /arcane/home/pictures/dusk.jpg (1280x800)"
pixel_near set-again 100 560 de7a48
pixel_near set-again 1200 100 271d35
pixel set-again 310 69 3a7bd5
# resolution: the display page of the settings, on virtio-gpu, then on
# Bochs's adapter: a smaller screen that nobody keeps goes back by itself,
# one that is kept is there at the next start. (The settings moved left to be
# on the smaller screen, and stay there.) The host makes its window
# larger, on the desktop, on the lock screen and in a text session. Nothing
# is lost on the way: as much memory is in use as before. With too little of
# it, nothing changes.
res_page="302,782 click pause1 250,217 click pause1"
cp build/arcane-disk.img build/resolution-disk.img
rm -f build/resolution*.vnc
# shellcheck disable=SC2046,SC2086
BOOT_TIMEOUT=170 BOOT_VGA=virtio BOOT_EXTRA="-vnc unix:build/vnc.sock" BOOT_WAIT=2 BOOT_DISK=build/resolution-disk.img boot build/arcane.img resolution \
  $(keys "jfetch") $(mouse $res_page 568,324 click 568,324 click 819,324 click 640,400) until:1024x768:now pause2 shot:res-asks until:1280x800:now pause2 shot:res-back \
  $(mouse 500,324 click 500,324 click 751,324 click) pause3 left ret pause2 shot:res-kept vnc:pointer vnc:size:1600:900 until:1600x900:now pause3 shot:res-window \
  vnc:size:1280:800 pause3 alt-tab pause1 $(keys "jfetch" "cat /arcane/system/appearance.txt")
serial_has resolution "screen: 1024x768 now"
serial_has resolution "screen: 1280x800 now"
serial_has resolution "screen: 1600x900 now"
serial_has resolution "screen 1024x768"
shot_size res-asks 1024 768
shot_size res-back 1280 800
shot_size res-kept 1024 768
shot_size res-window 1600 900
# The taskbar at the new bottom, and its line.
pixel res-asks 600 767 161020
pixel res-kept 600 732 54486a
pixel res-window 700 899 161020
if grep -q "^64x64, [0-9]* pixels, at 0,0: 000000 -" build/resolution.vnc; then echo "PASS [resolution] the screen has its own pointer"
else echo "FAIL [resolution] no pointer: $(cat build/resolution.vnc)"; ok=0; fi
if [ "$(grep -o "memory: [0-9]* MiB / " build/resolution.serial | sort | uniq -c | awk '{print $1}')" = 2 ]; then echo "PASS [resolution] as much memory in use as before"
else echo "FAIL [resolution] memory: $(grep -o "memory: [0-9]* MiB / " build/resolution.serial | tr '\n' ' ')"; ok=0; fi
# After a suspend the size is the same, and can change again.
# shellcheck disable=SC2046
BOOT_TIMEOUT=120 BOOT_VGA=virtio BOOT_EXTRA="-vnc unix:build/vnc.sock" BOOT_WAIT=2 BOOT_DISK=build/resolution-disk.img boot build/arcane.img resolution-sleep \
  pause2 shot:res-sleep-1 $(keys "suspend") $(wake) until:awake:after pause3 $(keys "clear") pause1 shot:res-sleep-2 vnc:size:1600:900 until:1600x900:now pause3 shot:res-sleep-3
serial_has resolution-sleep "suspend: awake after"
serial_has resolution-sleep "screen: 1600x900 now"
shot_size res-sleep-1 1024 768
shot_size res-sleep-2 1024 768
shot_size res-sleep-3 1600 900
pixel res-sleep-2 600 732 54486a
same_box res-sleep-1 res-sleep-2 280 733 300 34
# Bochs's adapter: 1024x768 from the start; then smaller, and back at once.
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/resolution-disk.img boot build/arcane.img resolution-std shot:res-again \
  $(mouse 302,750 click pause1 122,201 click pause1 440,308 click 691,308 click) until:800x600:now pause2 shot:res-small ret pause3 shot:res-again2
serial_has resolution-std "screen: 1024x768 now"
serial_has resolution-std "screen: 800x600 now"
shot_size res-again 1024 768
shot_size res-small 800 600
shot_size res-again2 1024 768
pixel res-again 600 732 54486a
pixel res-again2 600 732 54486a
# The glass look has more that is as large as the screen; 112 MiB are enough
# for arcane, not for four times that.
rm -rf build/res-root && cp -r build/root build/res-root && rm build/res-root/arcane/system/appearance.txt
jfs/target/release/mkjfs build/resolution-disk.img build/res-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=virtio BOOT_EXTRA="-m 112" BOOT_WAIT=2 BOOT_DISK=build/resolution-disk.img boot build/arcane.img resolution-low \
  $(mouse 785,755 click pause1 250,218 click pause1 568,317 click click click click click 820,317 click 640,400) pause2 shot:res-no \
  $(mouse 740,317 click click 820,317 click) until:1440x900:now pause3 shot:res-glass
serial_has resolution-low "screen: not 2560x1440: not enough memory for that size"
serial_has resolution-low "screen: 1440x900 now"
shot_size res-no 1280 800
shot_size res-glass 1440 900
rm -rf build/res-root
for f in resolution resolution-sleep resolution-std resolution-low; do
  if grep -q "jinxed panic" "build/$f.serial" 2>/dev/null; then echo "FAIL [$f] unexpected panic"; ok=0; fi
done

# settings-huge: a picture far too big for memory (a 54-byte BMP header
# saying 8192x4096) as the wallpaper at boot, with 128 MiB of memory: it is
# refused and arcane starts. Then the two pictures, taken in turn many times,
# do not use up the memory.
rm -rf build/huge-root && cp -r build/graphics-root build/huge-root
python3 - build/huge-root/arcane/home/pictures/huge.bmp <<'PY'
import struct, sys
h = b"BM" + struct.pack("<IHHI", 54, 0, 0, 54) + struct.pack("<IiiHHIIiiII", 40, 8192, 4096, 1, 24, 0, 0, 0, 0, 0, 0)
open(sys.argv[1], "wb").write(h)
PY
printf 'accent e8331c\nwallpaper /arcane/home/pictures/huge.bmp\nstyle classic\n' > build/huge-root/arcane/system/appearance.txt
rm -f build/huge-disk.img
jfs/target/release/mkjfs build/huge-disk.img build/huge-root >/dev/null
turns=""
for _ in 1 2 3 4 5 6 7 8; do turns="$turns 676,407 click pause1 931,407 click pause1"; done
# shellcheck disable=SC2046,SC2086
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/huge-disk.img boot build/arcane.img settings-huge \
  $(mouse 302,782 click pause1 $turns)
serial_has settings-huge "wallpaper: /arcane/home/pictures/huge.bmp: the picture is too big"
serial_has settings-huge "jyu: ready"
serial_has settings-huge "wallpaper: /arcane/home/pictures/dots.png (320x200)"
serial_has settings-huge "settings: accent e8331c, wallpaper /arcane/home/pictures/dusk.jpg"
for s in settings settings2 settings-huge; do
  if grep -q "jinxed panic" "build/$s.serial" 2>/dev/null; then echo "FAIL [$s] unexpected panic"; ok=0; fi
done

# uefi: arcane-boot for UEFI (OVMF) from the files of build/esp: the desktop
# on the firmware's screen, the files in memory, and a change that stays
# until power off.
# shellcheck disable=SC2046
BOOT_EFI=fat BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img uefi $(mouse 1008,163 click) \
  $(keys "ls" "write note.txt hi" "cat note.txt")
serial_has uefi "installer: closed"
serial_has uefi "arcane-boot (UEFI)"
serial_has uefi "boot: UEFI"
serial_has uefi "screen: 1280x800"
serial_has uefi "disk: in memory, $(disk_files) files (changes are lost at power off)"
serial_has uefi ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
serial_has uefi "jsh> cat note.txt"
pixel uefi 640 764 54486a
pixel uefi 300 57 54486a
pixel uefi 40 763 48b4dc
if grep -q "jinxed panic" build/uefi.serial 2>/dev/null; then echo "FAIL [uefi] unexpected panic"; ok=0; fi

# iso-cd, iso-usb: build/arcane.iso as a CD and as a USB stick (xHCI), with
# the UEFI firmware.
for how in cd usb; do
  # shellcheck disable=SC2046
  BOOT_EFI=$how BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img "iso-$how" $(mouse 1008,163 click) $(keys "ls")
  serial_has "iso-$how" "arcane-boot (UEFI)"
  serial_has "iso-$how" "disk: in memory, $(disk_files) files (changes are lost at power off)"
  serial_has "iso-$how" ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
  pixel "iso-$how" 640 764 54486a
done
# The same on a BIOS: the desktop at once, on a screen of the VBE's.
for how in cd usb; do
  # shellcheck disable=SC2046
  BOOT_DISK=iso-$how BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img "bios-$how" $(keys "ls")
  serial_has "bios-$how" "disk: in memory, $(disk_files) files (changes are lost at power off)"
  serial_has "bios-$how" "installer: none, this PC did not start with UEFI"
  serial_has "bios-$how" "screen: 1280x800"
  serial_has "bios-$how" ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
  pixel "bios-$how" 640 764 54486a
done

# usb: no PS/2 controller at all; keys and the mouse come through xHCI.
# shellcheck disable=SC2046
BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci -device usb-kbd -device usb-mouse" BOOT_VGA=std \
  boot build/arcane.img usb $(keys "ls") $(mouse 40,780 click shot:usb-menu)
serial_has usb "usb: xHCI, 8 ports, 1 keyboards, 1 mice, 0 hubs"
serial_has usb ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
pixel usb-menu 200 319 161020

# usb-hub: the keyboard and the mouse behind a hub, and the mouse behind a
# second hub on that one.
# shellcheck disable=SC2046
BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci,id=xhci -device usb-hub,bus=xhci.0,port=2 \
  -device usb-kbd,bus=xhci.0,port=2.1 -device usb-hub,bus=xhci.0,port=2.3 -device usb-mouse,bus=xhci.0,port=2.3.4" \
  BOOT_VGA=std boot build/arcane.img usb-hub $(keys "ls") $(mouse 40,780 click shot:usb-hub-menu)
serial_has usb-hub "usb: xHCI, 8 ports, 1 keyboards, 1 mice, 2 hubs"
serial_has usb-hub ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
pixel usb-hub-menu 200 319 161020

# usb-hotplug: nothing plugged in at boot; then a keyboard types, is taken
# out, another is plugged into the same port and types, and a mouse
# plugged in later opens the menu. (QEMU's USB 2 port 1 is the
# controller's port 5: ports 1 to 4 are its USB 3 ones.)
# shellcheck disable=SC2046
BOOT_MENU="" BOOT_VGA=std BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci,id=xhci" \
  boot build/arcane.img usb-hotplug pause8 mon:device_add:usb-kbd,bus=xhci.0,port=1,id=k1 pause2 $(keys "ls") pause1 \
  mon:device_del:k1 pause2 mon:device_add:usb-kbd,bus=xhci.0,port=1,id=k2 pause2 $(keys "cat notes.txt") pause1 \
  mon:device_add:usb-mouse,bus=xhci.0,port=3,id=m1 pause2 $(mouse 40,780 click shot:usb-hotplug-menu)
serial_has usb-hotplug "usb: xHCI, 8 ports, 0 keyboards, 0 mice, 0 hubs"
serial_has usb-hotplug "usb: port 5: 1 keyboards, 0 mice, 0 hubs"
serial_has usb-hotplug "usb: port 5 unplugged"
serial_has usb-hotplug ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
serial_has usb-hotplug "arcane is written from scratch: no Linux, Unix or BSD inside."
serial_has usb-hotplug "usb: port 7: 0 keyboards, 1 mice, 0 hubs"
pixel usb-hotplug-menu 200 319 161020
if [ "$(grep -c "usb: port 5: 1 keyboards" build/usb-hotplug.serial)" = 2 ]; then echo "PASS [usb-hotplug] the keyboard was taken twice"
else echo "FAIL [usb-hotplug] the keyboard was not taken twice"; ok=0; fi
if grep -q "jinxed panic" build/usb-hotplug.serial; then echo "FAIL [usb-hotplug] unexpected panic"; ok=0; fi

# usb-hub-hotplug: only a hub at boot (QEMU's port 2, the controller's
# port 6); then a keyboard plugged into its port 1 types, is taken out,
# another is plugged in there and types; then a keyboard and a mouse are
# plugged into its ports 2 and 4 at once, and the mouse opens the menu.
# shellcheck disable=SC2046
BOOT_MENU="" BOOT_VGA=std BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci,id=xhci -device usb-hub,bus=xhci.0,port=2" \
  boot build/arcane.img usb-hub-hotplug pause8 mon:device_add:usb-kbd,bus=xhci.0,port=2.1,id=k1 pause2 $(keys "ls") pause1 \
  mon:device_del:k1 pause2 mon:device_add:usb-kbd,bus=xhci.0,port=2.1,id=k2 pause2 $(keys "cat notes.txt") pause1 \
  mon:device_add:usb-kbd,bus=xhci.0,port=2.2,id=k3 mon:device_add:usb-mouse,bus=xhci.0,port=2.4,id=m1 pause3 \
  $(mouse 40,780 click shot:usb-hub-hotplug-menu)
serial_has usb-hub-hotplug "usb: xHCI, 8 ports, 0 keyboards, 0 mice, 1 hubs"
serial_has usb-hub-hotplug "usb: port 6.1: 1 keyboards, 0 mice, 0 hubs"
serial_has usb-hub-hotplug "usb: port 6.1 unplugged"
serial_has usb-hub-hotplug ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
serial_has usb-hub-hotplug "arcane is written from scratch: no Linux, Unix or BSD inside."
serial_has usb-hub-hotplug "usb: port 6.4: 0 keyboards, 1 mice, 0 hubs"
serial_has usb-hub-hotplug "usb: port 6.2: 1 keyboards, 0 mice, 0 hubs"
pixel usb-hub-hotplug-menu 200 319 161020
if [ "$(grep -c "usb: port 6.1: 1 keyboards" build/usb-hub-hotplug.serial)" = 2 ]; then echo "PASS [usb-hub-hotplug] the keyboard was taken twice"
else echo "FAIL [usb-hub-hotplug] the keyboard was not taken twice"; ok=0; fi
if grep -q "jinxed panic" build/usb-hub-hotplug.serial; then echo "FAIL [usb-hub-hotplug] unexpected panic"; ok=0; fi

# usb-stick: a FAT32 stick (made by mkfs.fat and mtools, kept sparse in
# jinxed/src/fat/fixtures) plugged in after boot: its files are in
# /arcane/usb/usb0, and jsh writes, adds to, makes, moves and deletes there
# (dosfstools and mtools check the stick after); files and folders are
# copied and moved between the stick and jfs, with Linux's and Windows'
# command names; text goes through |, > and <, and * stands for names;
# variables ($USER, %CITY%, ~), cd -, !! and date; taken out, they are gone; plugged in again,
# they are usb1 (a name is never given twice; QEMU lets go of a drive
# with its stick, hence a copy). (QEMU's stick is a USB 3
# one: its port 1 is the controller's port 1.)
# A Linux program changes only the case of a name there: the file stays.
python3 tools/sparse.py unpack jinxed/src/fat/fixtures/fat32.sparse build/stick.img
cp build/stick.img build/stick2.img
rm -rf build/stick-root && cp -r build/root build/stick-root
musl-gcc -static-pie -O2 -Wall -o build/stick-root/arcane/system/mv tests/linux/mv.c
rm -f build/stick-disk.img
jfs/target/release/mkjfs build/stick-disk.img build/stick-root >/dev/null
# shellcheck disable=SC2046
BOOT_TIMEOUT=360 BOOT_MENU="" BOOT_DISK=build/stick-disk.img BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0,port=2 \
  -drive if=none,id=stick,format=raw,file=build/stick.img -drive if=none,id=stick2,format=raw,file=build/stick2.img" \
  boot build/arcane.img usb-stick pause8 mon:device_add:usb-storage,bus=xhci.0,port=1,drive=stick,id=s1 pause3 \
  $(keys "ls /arcane" "ls /arcane/usb/usb0" "cat /arcane/usb/usb0/hello.txt" "cd /arcane/usb/usb0/photos" "ls" "write x.txt hi" "add x.txt there" "make trip" "move x.txt trip/notes-of-my-trip.txt" "cat trip/notes-of-my-trip.txt" "ls trip" "delete /arcane/usb/usb0/big.bin" "move /arcane/usb/usb0 /arcane/home" "cd /arcane/home") \
  pause1 vga:usb-stick-files \
  $(keys "clear" "cp notes.txt /arcane/usb/usb0" "cp -r /arcane/usb/usb0/photos pics" "cat \"pics/summer 2026.txt\"" \
    "dir pics\\trip" "echo Bye now > bye.txt" "mv bye.txt /arcane/usb/usb0" "type /arcane/usb/usb0/bye.txt" "ls" "rm -r pics" "ls") \
  pause1 vga:usb-stick-copy \
  $(keys "clear" "cat /arcane/usb/usb0/hello.txt | wc -w" "find /arcane/usb/usb0 -name \"*.txt\" | grep summer" \
    "ls *.txt && echo all good" "cat nothing || echo no file; echo then" "type notes.txt | findstr /i SCRATCH" \
    "find /arcane/usb/usb0 -type d > dirs.txt" "sort -r < dirs.txt | head -n 1") \
  pause1 vga:usb-stick-pipes \
  $(keys "clear" "set CITY=Kyoto" "echo Hello from %CITY%, \$USER" "export DAY=\"a fine day\"" "echo \${DAY} in ~" \
    "cd /arcane/usb/usb0" "cd -" "cat nothing" "echo \$?" "echo it is" "!!" "date" "whoami") \
  pause1 vga:usb-stick-vars \
  $(keys "clear" "cp notes.txt /arcane/usb/usb0/tabi.jx" "cp /arcane/system/programs/tabi.jx /arcane/usb/usb0" \
    "cp /arcane/usb/usb0/tabi.jx back.jx" "rm back.jx") pause3 \
  $(keys "cp -r /arcane/system/blocker /arcane/usb/usb0/a && cp -r /arcane/usb/usb0/a /arcane/usb/usb0/b; echo not this") ctrl-c pause1 $(keys "echo still here") \
  pause1 vga:usb-stick-stop mon:device_del:s1 pause2 $(keys "ls /arcane/usb" "ls /arcane/usb/usb0") \
  mon:device_add:usb-storage,bus=xhci.0,port=1,drive=stick2,id=s2 pause3 $(keys "ls /arcane/usb" "cat /arcane/usb/usb1/hello.txt" \
    "cd /arcane/usb/usb1" "run /arcane/system/mv hello.txt Hello.Txt" "cat Hello.Txt")
serial_has usb-stick "usb: port 1: 0 keyboards, 0 mice, 0 hubs, 1 disks"
serial_has usb-stick "usb: usb0 is FAT32, in /arcane/usb/usb0"
screen_has usb-stick-files "hello from a FAT stick"
serial_has usb-stick "home/  linux/  system/  usb/"
serial_has usb-stick "A long file name.txt"
serial_has usb-stick "hello from a FAT stick"
serial_has usb-stick "summer 2026.txt"
serial_has usb-stick "notes-of-my-trip.txt"
serial_has usb-stick "move: can't change /arcane/usb/usb0"
if tr -d '\r' <build/usb-stick.serial | grep -A1 -x "hi" | grep -qx "there"; then echo "PASS [usb-stick] written and read back"
else echo "FAIL [usb-stick] not written"; ok=0; fi
if command -v fsck.fat >/dev/null 2>&1 || [ -x /usr/sbin/fsck.fat ]; then
  if PATH="$PATH:/usr/sbin" fsck.fat -n build/stick.img >build/usb-stick.fsck 2>&1 && ! grep -v "Free cluster summary" build/usb-stick.fsck | grep -q wrong; then echo "PASS [usb-stick] fsck.fat finds it sound"
  else echo "FAIL [usb-stick] fsck.fat: $(cat build/usb-stick.fsck)"; ok=0; fi
fi
if command -v mtype >/dev/null 2>&1; then
  if [ "$(MTOOLS_SKIP_CHECK=1 mtype -i build/stick.img "::photos/trip/notes-of-my-trip.txt")" = "$(printf 'hi\nthere')" ] && ! MTOOLS_SKIP_CHECK=1 mdir -i build/stick.img ::big.bin >/dev/null 2>&1; then echo "PASS [usb-stick] mtools reads what jsh wrote"
  else echo "FAIL [usb-stick] mtools does not read what jsh wrote"; ok=0; fi
fi
screen_has usb-stick-copy "summer"
screen_has usb-stick-copy "notes-of-my-trip.txt"
screen_has usb-stick-copy "Bye now"
serial_has usb-stick "notes.txt  pics/  pictures/"
screen_has usb-stick-copy ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
if command -v mtype >/dev/null 2>&1; then
  if MTOOLS_SKIP_CHECK=1 mtype -i build/stick.img ::notes.txt | cmp -s - root/arcane/home/notes.txt && [ "$(MTOOLS_SKIP_CHECK=1 mtype -i build/stick.img ::bye.txt)" = "Bye now" ]; then echo "PASS [usb-stick] copied and moved onto the stick"
  else echo "FAIL [usb-stick] not copied or moved onto the stick"; ok=0; fi
fi
screen_has usb-stick-pipes "      5"
screen_has usb-stick-pipes "/arcane/usb/usb0/Photos/summer 2026.txt"
screen_has usb-stick-pipes "notes.txt  welcome.txt"
screen_has usb-stick-pipes "all good"
screen_has usb-stick-pipes "cat: not found: nothing"
screen_has usb-stick-pipes "no file"
screen_has usb-stick-pipes "then"
screen_has usb-stick-pipes "$(head -1 root/arcane/home/notes.txt)"
screen_has usb-stick-pipes "/arcane/usb/usb0/Photos/trip"
screen_has usb-stick-vars "Hello from Kyoto, arcane"
screen_has usb-stick-vars "a fine day in /arcane/home"
screen_has usb-stick-vars "/arcane/home"
screen_has usb-stick-vars "1"
screen_has usb-stick-vars "echo it is"
if python3 -c 'import sys,re; d=open("build/usb-stick-vars.vga","rb").read(); rows=[bytes(d[r*160+i] for i in range(0,160,2)).decode("cp437").rstrip() for r in range(25)]; sys.exit(0 if any(re.fullmatch(r"20\d\d-\d\d-\d\d \d\d:\d\d", r) for r in rows) else 1)'; then echo "PASS [usb-stick] date shows the day and time"
else echo "FAIL [usb-stick] date"; ok=0; fi
# A program of 500 KiB copied over a small file, and a long copy that
# Ctrl+C on the USB keyboard stops (with the rest of its line), leaving
# the stick sound (fsck.fat above).
if command -v mtype >/dev/null 2>&1; then
  if MTOOLS_SKIP_CHECK=1 mcopy -n -i build/stick.img ::tabi.jx - | cmp -s - build/root/arcane/system/programs/tabi.jx; then echo "PASS [usb-stick] a large file copied over a small one"
  else echo "FAIL [usb-stick] the large file is not the same"; ok=0; fi
fi
screen_has usb-stick-stop "jsh: stopped"
screen_has usb-stick-stop "still here"
if grep -qx "not this" <(tr -d '\r' <build/usb-stick.serial); then echo "FAIL [usb-stick] the line went on after Ctrl+C"; ok=0; fi
serial_has usb-stick "usb: port 1 unplugged"
serial_has usb-stick "(empty)"
serial_has usb-stick "ls: not found: /arcane/usb/usb0"
serial_has usb-stick "usb: usb0 is FAT32, in /arcane/usb/usb1"
serial_has usb-stick "mv: ok"
if [ "$(grep -c "hello from a FAT stick" build/usb-stick.serial)" = 3 ]; then echo "PASS [usb-stick] read again as usb1, and after mv"
else echo "FAIL [usb-stick] not read again as usb1, or gone after mv"; ok=0; fi
if grep -q "jinxed panic" build/usb-stick.serial; then echo "FAIL [usb-stick] unexpected panic"; ok=0; fi

# usb-exfat: an exFAT stick (made by mkfs.exfat and exfat-fuse,
# tools/make-exfat-fixtures.sh), as those over 32 GiB are: read, written,
# and found sound by fsck.exfat after.
python3 tools/sparse.py unpack jinxed/src/fat/fixtures/exfat.sparse build/exfat.img
# shellcheck disable=SC2046
BOOT_TIMEOUT=240 BOOT_MENU="" BOOT_VGA=std BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0,port=2 \
  -drive if=none,id=stick,format=raw,file=build/exfat.img" \
  boot build/arcane.img usb-exfat pause8 mon:device_add:usb-storage,bus=xhci.0,port=1,drive=stick,id=s1 pause3 \
  $(keys "cd /arcane/usb/usb0" "ls" "cat hello.txt" "ls photos" "cp /arcane/system/programs/tabi.jx browser.jx" "echo from arcane > note.txt" "add note.txt twice" \
    "make trip" "mv note.txt trip/a-longer-name-than-before.txt" "cat trip/a-longer-name-than-before.txt" "rm big.bin" "cp -r trip /arcane/home" "ls /arcane/home/trip" "ls") \
  pause3 shot:usb-exfat pause1 mon:device_del:s1 pause2 $(keys "ls /arcane/usb")
serial_has usb-exfat "usb: usb0 is exFAT, in /arcane/usb/usb0"
serial_has usb-exfat "hello from an exFAT stick"
serial_has usb-exfat "été à Paris.txt"
serial_has usb-exfat "a-longer-name-than-before.txt"
if tr -d '\r' <build/usb-exfat.serial | grep -A1 -x "from arcane" | grep -qx "twice"; then echo "PASS [usb-exfat] written and read back"
else echo "FAIL [usb-exfat] not written"; ok=0; fi
if tr -d '\r' <build/usb-exfat.serial | grep browser.jx | grep trip/ | grep -vq big.bin; then echo "PASS [usb-exfat] copied, made and deleted"
else echo "FAIL [usb-exfat] not copied, made or deleted"; ok=0; fi
serial_has usb-exfat "(empty)"
if [ -x /usr/sbin/fsck.exfat ]; then
  if /usr/sbin/fsck.exfat -n build/exfat.img >build/usb-exfat.fsck 2>&1 && grep -q ": clean. directories 3, files 6" build/usb-exfat.fsck; then echo "PASS [usb-exfat] fsck.exfat finds it sound"
  else echo "FAIL [usb-exfat] fsck.exfat: $(cat build/usb-exfat.fsck)"; ok=0; fi
fi
if grep -q "jinxed panic" build/usb-exfat.serial; then echo "FAIL [usb-exfat] unexpected panic"; ok=0; fi

# accents: a French keyboard (the keys are QEMU's, US ones: 2 types é,
# bracket_left then e types ê), names with accents, in the desktop, and in
# the PC's own text mode.
rm -rf build/accents-root && cp -r build/root build/accents-root
printf 'region 1\nkeyboard fr\n' > build/accents-root/arcane/system/region.txt
rm -f build/accents.img
jfs/target/release/mkjfs build/accents.img build/accents-root >/dev/null
# "echo ça, fenêtre > été.txt", "ls", "cat ét" and Tab, "cat ete.txt" with
# the first letter taken back.
fr="e c h o spc 9 q m spc f e n bracket_left e t r e spc shift-less spc 2 t 2 shift-comma t x t ret l s ret c q t spc 2 t tab ret e c h o spc 2 2 backspace 0 ret"
# shellcheck disable=SC2086
BOOT_VGA=std BOOT_DISK=build/accents.img boot build/arcane.img accents $fr shot:accents
# shellcheck disable=SC2086
BOOT_MENU="down ret" BOOT_VGA=std BOOT_DISK=build/accents.img boot build/arcane.img accents-text $fr
for run in accents accents-text; do
  serial_has $run "jsh> echo ça, fenêtre > été.txt"
  serial_has $run "jsh> cat été.txt"
  serial_has $run "jsh> echo éà"
done
if tr -d '\r' <build/accents.serial | grep -A1 -x "jsh> cat été.txt" | grep -qx "ça, fenêtre"; then echo "PASS [accents] written and read back"
else echo "FAIL [accents] not written"; ok=0; fi
screen_has accents-text "jsh> cat été.txt"
screen_has accents-text "ça, fenêtre"
screen_has accents-text "éà"

# kumi, the boot menu of arcane-boot. BIOS: the menu in 80x25 text, Down to
# "arcane (text mode)" on a machine that has the desktop: jyu stays in VGA
# text. The countdown boots arcane with no key. Safe mode starts no service,
# check the disk reads every file, reboot reboots (QEMU then stops).
BOOT_MENU="vga:kumi-bios down pause0.3 vga:kumi-bios2 ret" BOOT_VGA=std boot build/arcane.img kumi-text $(keys "ls")
screen_has kumi-bios "   kumi · arcane-boot 0.1"
screen_has kumi-bios "      arcane boots in 5 s"
screen_has kumi-bios2 "      arcane (text mode)"
screen_has kumi-bios2 "      countdown stopped"
screen_has kumi-bios2 " more To come"
serial_has kumi-text "kumi: menu"
serial_has kumi-text "kumi: arcane (text mode)"
serial_has kumi-text "kumi: text mode"
serial_has kumi-text "screen: text 80x25"
screen_has kumi-text "jsh> ls"
BOOT_MENU="" boot build/arcane.img kumi-wait pause6 $(keys "ls")
if tr -d '\r' < build/kumi-wait.serial 2>/dev/null | grep -qx "kumi: arcane"; then echo "PASS [kumi-wait] the countdown booted arcane"
else echo "FAIL [kumi-wait] the countdown did not boot arcane"; ok=0; fi
serial_has kumi-wait "notes.txt  pictures/  welcome.txt"
rm -rf build/kumi-root && cp -r build/root build/kumi-root
printf 'run clock 30\nstart at boot\n' > build/kumi-root/arcane/system/services/ticker.txt
rm -f build/kumi-disk.img
jfs/target/release/mkjfs build/kumi-disk.img build/kumi-root >/dev/null
BOOT_DISK=build/kumi-disk.img boot build/arcane.img kumi-normal
serial_has kumi-normal "hajime: ticker started at boot"
BOOT_MENU="down down ret" BOOT_DISK=build/kumi-disk.img boot build/arcane.img kumi-safe $(keys "tasks")
serial_has kumi-safe "kumi: safe mode"
serial_has kumi-safe "hajime: safe mode: no service started at boot"
if grep -q "started at boot (task" build/kumi-safe.serial 2>/dev/null || grep -q " clock" build/kumi-safe.serial 2>/dev/null
then echo "FAIL [kumi-safe] a service started"; ok=0
else echo "PASS [kumi-safe] no service started"; fi
BOOT_MENU="down down down ret" boot build/arcane.img kumi-check
serial_has kumi-check "kumi: check the disk"
serial_has kumi-check "folders, "
serial_has kumi-check "KiB read: all readable"
serial_has kumi-check "jyu: ready"
BOOT_MENU="up ret" boot build/arcane.img kumi-reboot
serial_has kumi-reboot "kumi: reboot"
if grep -q "arcane 0.1" build/kumi-reboot.serial 2>/dev/null; then echo "FAIL [kumi-reboot] jinxed started"; ok=0
else echo "PASS [kumi-reboot] rebooted"; fi

# kumi on UEFI: the menu on the firmware's screen (paper, the chosen entry
# in dark red, the picture at the right), then text mode: jyu's
# cells on the whole screen, twice their size, no desktop.
BOOT_MENU="pause0.5 shot:kumi-menu down ret" BOOT_EFI=fat BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img kumi-uefi \
  $(keys "ls") shot:kumi-uefi-text
serial_has kumi-uefi "kumi: menu"
serial_has kumi-uefi "kumi: arcane (text mode)"
serial_has kumi-uefi "screen: text 80x25 on 1280x800"
serial_has kumi-uefi "notes.txt  pictures/  welcome.txt"
pixel kumi-menu 5 5 d4d4cb
pixel kumi-menu 119 200 7a1f1f
pixel kumi-menu 850 180 d4d4cb
pixel kumi-menu 650 400 161616
pixel kumi-uefi-text 5 0 000000
pixel kumi-uefi-text 640 764 000000
if grep -q "jinxed panic" build/kumi-uefi.serial 2>/dev/null; then echo "FAIL [kumi-uefi] unexpected panic"; ok=0; fi
# "UEFI firmware settings": OsIndications asks the firmware for its
# settings at the next start, and the machine restarts.
BOOT_MENU="down down down down down ret" BOOT_EFI=fat BOOT_VGA=std boot build/arcane.img kumi-firmware
serial_has kumi-firmware "kumi: UEFI firmware settings"
if python3 -c 'import sys; sys.exit(0 if "OsIndications\0".encode("utf-16-le") in open("build/ovmf-vars.fd","rb").read() else 1)'
then echo "PASS [kumi-firmware] OsIndications set"
else echo "FAIL [kumi-firmware] OsIndications not set"; ok=0; fi

# jyu: "hel" Tab Enter -> help; "abc" Enter -> unknown; "h" Tab Tab -> list;
# Ctrl+C; Up Up Enter -> help again (history: help, abc).
tools/build.sh >/dev/null || { echo "FAIL: build"; exit 1; }
boot build/arcane.img keys \
  h e l tab ret \
  a b c ret \
  h tab tab ctrl-c \
  up up ret
serial_has keys "jsh> help"
serial_has keys "commands:"
serial_has keys "unknown command: abc - type help"
serial_has keys "help  hostname  history  head"
serial_has keys "^C"
n=$(grep -c "^jsh> help$" build/keys.serial 2>/dev/null)
if [ "$n" = 2 ]; then echo "PASS [keys] Up Up Enter ran help again"
else echo "FAIL [keys] 'jsh> help' submitted $n times, expected 2"; ok=0; fi
# last_row NAME: last non-empty row of the VGA dump
last_row() {
  python3 -c '
import sys
d = open(sys.argv[1], "rb").read()
rows = ["".join(chr(d[(r*80+c)*2]) for c in range(80)).rstrip() for r in range(25)]
print([r for r in rows if r][-1])' "build/$1.vga" 2>/dev/null
}
last=$(last_row keys)
if [ "$last" = "jsh>" ]; then echo "PASS [keys] screen ends with an empty prompt"
else echo "FAIL [keys] last screen row is '$last'"; ok=0; fi

# jsh: "ls"; "cat wel"+Tab; "cd /arcane/sys"+Tab; "where"; "cat v"+Tab; "cd .."; "ls"
boot build/arcane.img shell \
  l s ret \
  c a t spc w e l tab ret \
  c d spc slash a r c a n e slash s y s tab ret \
  w h e r e ret \
  c a t spc v tab ret \
  c d spc dot dot ret \
  l s ret
serial_has shell "notes.txt  pictures/  welcome.txt"
serial_has shell "jsh> cat welcome.txt"
serial_has shell "Welcome to arcane 0.1."
serial_has shell "jsh> cd /arcane/system/"
serial_has shell "/arcane/system"
serial_has shell "jsh> cat version.txt"
serial_has shell "home/  linux/  system/"
last=$(last_row shell)
if [ "$last" = "jsh>" ]; then echo "PASS [shell] screen ends with an empty prompt"
else echo "FAIL [shell] last screen row is '$last'"; ok=0; fi

# programs: "run hel"+Tab x2; "run count"; "run crash"; "where"; "run notes.txt";
# what a program shows through | and >
# shellcheck disable=SC2046
boot build/arcane.img programs \
  r u n spc h e l tab ret \
  r u n spc h e l l o ret \
  r u n spc c o u n t ret \
  r u n spc c r a s h ret \
  w h e r e ret \
  r u n spc n o t e s dot t x t ret \
  $(keys "run count | wc -w" "run hello > h.txt" "cat h.txt | search -c arcane")
n=$(grep -c "^Hello arcane$" build/programs.serial 2>/dev/null)
if [ "$n" = 2 ]; then echo "PASS [programs] hello ran twice, and once into a file"
else echo "FAIL [programs] 'Hello arcane' printed $n times, expected 2"; ok=0; fi
serial_has programs "      5"
if tr -d '\r' <build/programs.serial | grep -A1 -xF 'jsh> cat h.txt | search -c arcane' | grep -qx 1; then echo "PASS [programs] run's output went to a file"
else echo "FAIL [programs] run's output not in the file"; ok=0; fi
serial_has programs "1 4 9 16 25"
serial_has programs "about to crash"
serial_has programs "program crashed: divide error at 0x4000"
serial_has programs "/arcane/home"
serial_has programs "run: not a program: notes.txt"
if grep -q "jinxed panic" build/programs.serial 2>/dev/null; then echo "FAIL [programs] unexpected panic"; ok=0; fi
last=$(last_row programs)
if [ "$last" = "jsh>" ]; then echo "PASS [programs] screen ends with an empty prompt"
else echo "FAIL [programs] last screen row is '$last'"; ok=0; fi

# programs with memory, files and arguments (M6 syscalls)
# shellcheck disable=SC2046
boot build/arcane.img syscalls $(keys "run bounds" "run same notes.txt /arcane/home/notes.txt" \
  "run same notes.txt welcome.txt" "run same notes.txt nope" "where")
serial_has syscalls "index out of bounds"
serial_has syscalls "program exited with code 101"
n=$(grep -c "^same$" build/syscalls.serial 2>/dev/null)
if [ "$n" = 1 ]; then echo "PASS [syscalls] same reads two files given as arguments"
else echo "FAIL [syscalls] 'same' printed $n times, expected 1"; ok=0; fi
serial_has syscalls "different at byte 0"
serial_has syscalls "same: cannot read nope"
if grep -q "jinxed panic" build/syscalls.serial 2>/dev/null; then echo "FAIL [syscalls] unexpected panic"; ok=0; fi

# files: changes on the jfs disk, kept across a reboot (also a line added
# at the very end, which jsh puts on the disk a second later).
cp build/arcane-disk.img build/files-disk.img
# shellcheck disable=SC2046
BOOT_DISK=build/files-disk.img boot build/arcane.img files $(keys \
  "write note.txt hello disk" "add note.txt line two" "make box" "move note.txt box" \
  "cat box/note.txt" "ls" "disk" "add box/note.txt line three")
serial_has files "jsh> cat box/note.txt"
serial_has files "hello disk"
serial_has files "line two"
serial_has files ".tabi/  box/  chime.wav  documents/  downloads/  notes.txt  pictures/"
serial_has files "disk: $(($(disk_mib) * 1024)) KiB"
# shellcheck disable=SC2046
BOOT_DISK=build/files-disk.img boot build/arcane.img persist $(keys "cat box/note.txt")
serial_has persist "line three"
n=$(grep -c "^hello disk$" build/persist.serial 2>/dev/null)
if [ "$n" = 1 ]; then echo "PASS [persist] the file is still there after a reboot"
else echo "FAIL [persist] 'hello disk' printed $n times, expected 1"; ok=0; fi
if grep -q "^folder /arcane/home/box$" <(tr -d '\0' < build/files-disk.img); then echo "PASS [persist] the table on disk is text"
else echo "FAIL [persist] no 'folder /arcane/home/box' line in the table"; ok=0; fi

# nodisk: no data disk -> a RAM disk, and jsh still works.
# shellcheck disable=SC2046
BOOT_DISK=none boot build/arcane.img nodisk $(keys "ls /arcane" "write x.txt hi" "cat x.txt" "disk")
serial_has nodisk "disk: none - files are kept in memory only"
serial_has nodisk "home/  system/"
serial_has nodisk "files are kept in memory only"
n=$(grep -c "^hi$" build/nodisk.serial 2>/dev/null)
if [ "$n" = 1 ]; then echo "PASS [nodisk] write and cat work in memory"
else echo "FAIL [nodisk] 'hi' printed $n times, expected 1"; ok=0; fi
for f in files persist nodisk; do
  if grep -q "jinxed panic" "build/$f.serial" 2>/dev/null; then echo "FAIL [$f] unexpected panic"; ok=0; fi
done

# many: a disk of 6000 more files, in 60 folders, with names of 100 bytes
# and more (with '+', '@', ',' and spaces), and a file whose path is 255
# bytes long (reached with cd, as a jsh line holds 255 characters). A file
# written there is still there after a reboot.
rm -rf build/many-root && cp -r build/root build/many-root
python3 - build/many-root/arcane/home <<'PY'
import os, sys
home = sys.argv[1]
for f in range(60):
    d = os.path.join(home, "many", f"f{f:02}")
    os.makedirs(d)
    for i in range(100):
        name = f"{i:03}-lib+gtk@3,0 icon-theme" + "-x" * (40 + i % 10) + ".svg"
        open(os.path.join(d, name), "w").write(f"many {f} {i}\n")
parts = ["deep"] + [f"a-long-folder-name+{k}@one,two".ljust(60, "z") for k in (1, 2, 3)]
d = os.path.join(home, *parts)
os.makedirs(d)
name = "the-file-at-the-end-of-a-path-of-255-bytes".ljust(54, "y")
path = "/arcane/home/" + "/".join(parts) + "/" + name
assert len(path) == 255, len(path)
open(os.path.join(d, name), "w").write("deep: 255 bytes of path\n")
print("\n".join(parts[1:] + [name]), file=open("build/many-names.txt", "w"))
PY
rm -f build/many-disk.img
jfs/target/release/mkjfs --sectors 131072 build/many-disk.img build/many-root >/dev/null
mapfile -t deep < build/many-names.txt
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_DISK=build/many-disk.img boot build/arcane.img many pause5 $(keys "ls many/f42" "cd deep" \
  "cd ${deep[0]}" "cd ${deep[1]}" "cd ${deep[2]}" "where" "cat ${deep[3]}" "cd /arcane/home" "write new.txt kept" "disk")
serial_has many "disk: 64 MiB, $(disk_files 6001) files"
serial_has many "099-lib+gtk@3,0 icon-theme$(printf -- '-x%.0s' $(seq 49)).svg"
serial_has many "/arcane/home/deep/${deep[0]}/${deep[1]}/${deep[2]}"
serial_has many "deep: 255 bytes of path"
serial_has many "$(disk_files 6002) files, $(($(find build/root -mindepth 1 -type d | wc -l) + 66)) folders"
# shellcheck disable=SC2046
BOOT_DISK=build/many-disk.img boot build/arcane.img many2 pause5 $(keys "cat new.txt")
serial_has many2 "kept"
for f in many many2; do
  if grep -q "jinxed panic" "build/$f.serial" 2>/dev/null; then echo "FAIL [$f] unexpected panic"; ok=0; fi
done

# huge-table: 120,000 files, as with a Flatpak runtime or two; files are
# written, moved and deleted among them, and are there after a restart.
rm -rf build/most-root
cp -r build/root build/most-root
python3 - <<'PY'
import os
for f in range(400):
    d = f"build/most-root/arcane/linux/flat/runtime/org.gnome.Platform/files/share/{f:03}"
    os.makedirs(d)
    for i in range(300):
        open(f"{d}/{i:03}-symbolic.svg", "w").write(f"icon {f} {i}\n")
PY
rm -f build/most-disk.img
jfs/target/release/mkjfs build/most-disk.img build/most-root >/dev/null
rm -rf build/most-root
p=/arcane/linux/flat/runtime/org.gnome.Platform/files/share
# shellcheck disable=SC2046
BOOT_WAIT=6 BOOT_DISK=build/most-disk.img boot build/arcane.img huge-table pause8 $(keys "cd $p" "cat 399/299-symbolic.svg" \
  "write new.txt kept" "move 123 moved" "delete 200/000-symbolic.svg" "cat moved/045-symbolic.svg" "disk")
serial_has huge-table " $(disk_files 120000) files"
serial_has huge-table "icon 399 299"
serial_has huge-table "icon 123 45"
# shellcheck disable=SC2046
BOOT_WAIT=6 BOOT_DISK=build/most-disk.img boot build/arcane.img huge-table2 pause8 $(keys "cd $p" "cat new.txt" "cat moved/299-symbolic.svg" \
  "cat 200/000-symbolic.svg" "cat 200/001-symbolic.svg")
serial_has huge-table2 "kept"
serial_has huge-table2 "icon 123 299"
serial_has huge-table2 "icon 200 1"
if grep -q "icon 200 0" build/huge-table2.serial; then echo "FAIL [huge-table2] a deleted file is back"; ok=0; fi
rm -f build/most-disk.img
for f in huge-table huge-table2; do
  if grep -q "jinxed panic" "build/$f.serial" 2>/dev/null; then echo "FAIL [$f] unexpected panic"; ok=0; fi
done

# selfhost: the compiler on the disk compiles hello, then itself; the copy it
# makes in arcane is the same file as the one built on the host.
# shellcheck disable=SC2046
BOOT_WAIT=20 boot build/arcane.img selfhost $(keys "run jlc /arcane/system/source/hello.jl hi.jx" "run hi" \
  "run jlc /arcane/system/source/jlc.jl j2.jx" "run same j2.jx /arcane/system/programs/jlc.jx" "ls")
serial_has selfhost "Hello arcane"
n=$(grep -c "^same$" build/selfhost.serial 2>/dev/null)
if [ "$n" = 1 ]; then echo "PASS [selfhost] jlc compiled in arcane is the same as jlc built on the host"
else echo "FAIL [selfhost] 'same' printed $n times, expected 1"; ok=0; fi
serial_has selfhost "downloads/  hi.jx  j2.jx  notes.txt  pictures/"
if grep -q "jinxed panic" build/selfhost.serial 2>/dev/null; then echo "FAIL [selfhost] unexpected panic"; ok=0; fi

# tasks: several programs at once.
# shellcheck disable=SC2046
BOOT_WAIT=4 boot build/arcane.img tasks $(keys "go spin" "go spin" "run hello" "tasks" "stop 2" "stop 3" "tasks" \
  "run pair" "run spin") ctrl-c $(keys "go clock 2") w h
serial_has tasks "Hello arcane"
n=$(grep -cE "(ready    |running  ) spin$" build/tasks.serial 2>/dev/null)
if [ "$n" = 2 ]; then echo "PASS [tasks] two spins listed while they run, none after stop"
else echo "FAIL [tasks] 'spin' listed $n times, expected 2"; ok=0; fi
serial_has tasks "[2] spin stopped"
serial_has tasks "[3] spin stopped"
serial_has tasks "pair: hello gave 0, count gave 0"
serial_has tasks "program stopped"
serial_has tasks "clock: 2 s"
serial_has tasks "clock done"
screen_has tasks "jsh> wh"
if grep -q "jinxed panic" build/tasks.serial 2>/dev/null; then echo "FAIL [tasks] unexpected panic"; ok=0; fi

# services: on their own disk.
rm -rf build/services-root && cp -r build/root build/services-root
sv=build/services-root/arcane/system/services
printf 'run clock 30\nstart at boot\n' > "$sv/ticker.txt"
printf '# crashes at once, again and again\nrun crash\nrestart on crash\n' > "$sv/crashy.txt"
printf 'run clock\nfly away\n' > "$sv/broken.txt"
printf 'run nothing\nstart at boot\n' > "$sv/missing.txt"
printf 'run chatty\nstart at boot\n' > "$sv/chatty.txt"
build/jxrun build/jlc3.jx tests/services/chatty.jl build/services-root/arcane/system/programs/chatty.jx
build/jxrun build/jlc3.jx tests/services/spawner.jl build/services-root/arcane/system/programs/spawner.jx
printf 'run spawner\nrestart on crash\n' > "$sv/spawner.txt"
# A program dropped in the home folder must not take the place of a service's.
cp build/services-root/arcane/system/programs/crash.jx build/services-root/arcane/home/clock.jx
rm -f build/services-disk.img
jfs/target/release/mkjfs build/services-disk.img build/services-root >/dev/null
# shellcheck disable=SC2046
BOOT_WAIT=2 BOOT_DISK=build/services-disk.img boot build/arcane.img services $(keys "services" "start crashy" "start spawner") pause7 \
  $(keys "services" "tasks" "stop ticker" "stop ticker" "start ticker" "start ticker" "start nope" \
  "cat /arcane/system/logs/crashy.txt" "cat /arcane/system/logs/ticker.txt" "ls /arcane/system/logs" \
  "cat /arcane/system/logs/chatty.txt" "where")
serial_has services "hajime: broken: bad file: line 2: not run, start at boot or restart on crash"
serial_has services "hajime: can't start missing: run: program not found"
serial_has services "hajime: ticker started at boot (task"
serial_has services "hajime: chatty started at boot (task"
serial_has services "spawner          failed (see /arcane/system/logs/spawner.txt)"
if sed -n '/^jsh> tasks$/,/^jsh> stop ticker$/p' build/services.serial | grep -qE "^ +[0-9]+  [a-z]+ +spin$"
then echo "FAIL [services] spin left behind by spawner"; ok=0
else echo "PASS [services] what a service started ends with it"; fi
serial_has services "missing          failed (see /arcane/system/logs/missing.txt), at boot"
serial_has services "chatty           done, at boot"
logs=$(grep -A1 "^jsh> ls /arcane/system/logs$" build/services.serial | tail -1)
if [[ " $logs " == *" chatty.old.txt "* && " $logs " == *" chatty.txt "* ]]
then echo "PASS [services] a full log moves to chatty.old.txt"
else echo "FAIL [services] logs: $logs"; ok=0; fi
serial_has services "chatty: a line long enough to fill a log file quickly, number 599"
n=$(grep -cE "^ticker +running \(task [0-9]+\), at boot$" build/services.serial 2>/dev/null)
if [ "$n" = 2 ]; then echo "PASS [services] ticker runs from boot"; else echo "FAIL [services] ticker not running from boot ($n)"; ok=0; fi
serial_has services "clock            stopped"
n=$(grep -cE "^crashy started \(task [0-9]+\)$" build/services.serial 2>/dev/null)
if [ "$n" = 1 ]; then echo "PASS [services] start crashy"; else echo "FAIL [services] start crashy ($n)"; ok=0; fi
serial_has services "crashy           failed (see /arcane/system/logs/crashy.txt)"
serial_has services "ticker stopped"
serial_has services "stop: ticker is not running"
serial_has services "start: ticker is already running"
serial_has services "start: nope: no file in /arcane/system/services"
n=$(grep -c "^about to crash$" build/services.serial 2>/dev/null)
if [ "$n" = 5 ]; then echo "PASS [services] crashy ran 5 times, its output in its log"
else echo "FAIL [services] 'about to crash' shown $n times, expected 5 (from the log)"; ok=0; fi
serial_has services "restarting in 1 s"
serial_has services "crashed 5 times in a row: not restarted"
serial_has services "[0 s] started as task"
serial_has services "clock: 1 s"
serial_has services "] stopped"
if sed -n '1,/^jsh> cat/p' build/services.serial | grep -q "clock: 1 s\|about to crash\|^chatty:"
then echo "FAIL [services] a service wrote on the screen"; ok=0
else echo "PASS [services] services write to their logs only"; fi
serial_has services "jsh> where"
screen_has services "jsh>"
if grep -q "jinxed panic" build/services.serial 2>/dev/null; then echo "FAIL [services] unexpected panic"; ok=0; fi

# sound: an AC'97 card; what it plays is recorded and checked.
rm -rf build/sound-root && cp -r build/root build/sound-root
python3 -c '
import math, struct, wave, sys
w = wave.open(sys.argv[1], "wb"); w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
w.writeframes(b"".join(struct.pack("<hh", v, v) for v in (int(12000 * math.sin(2 * math.pi * 523 * i / 44100)) for i in range(22050))))
' build/sound-root/arcane/home/c5.wav
rm -f build/sound-disk.img
jfs/target/release/mkjfs build/sound-disk.img build/sound-root >/dev/null
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_SOUND=build/sound.wav BOOT_DISK=build/sound-disk.img boot build/arcane.img sound \
  $(keys "run beep 440 500") pause1 $(keys "go beep 660 4500" "run beep 880 1000") pause2 \
  $(keys "run beep 300 5000") pause1 ctrl-c pause1 $(keys "volume 0" "run beep 500 500" "volume 80") pause1 \
  pause2 $(keys "run tune c e g") pause1 $(keys "run play c5.wav") pause1 $(keys "run play chime.wav") pause1 \
  $(keys "run play nothing.wav" "volume")
serial_has sound "sound: AC'97, 48000 Hz"
serial_has sound "program stopped"
serial_has sound "volume: 0%"
serial_has sound "play: file not found"
serial_has sound "volume: 80%"
if python3 tools/check-sound.py build/sound.wav 440:400-600 660+880:4000-5000 300:300-3000 \
     262+330+392:600-900 523:400-600 1319+988:500-1000 > build/sound.check; then cat build/sound.check
else cat build/sound.check; ok=0; fi
if grep -q "jinxed panic" build/sound.serial 2>/dev/null; then echo "FAIL [sound] unexpected panic"; ok=0; fi

# music, monitor, calc: the player plays a folder without a gap from file to
# file (WAV at 44100 Hz, MP3, Ogg, FLAC), is held and stopped by the media
# keys from behind another window, and shows a cover; the monitor finds a
# program by its name and ends it after a question; the calculator's result
# goes through the clipboard. What music was told to repeat is still there
# after a restart.
rm -rf build/music-root && cp -r build/root build/music-root
mkdir -p build/music-root/arcane/home/music/more
python3 -c '
import math, struct, wave, sys
w = wave.open(sys.argv[1], "wb"); w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
w.writeframes(b"".join(struct.pack("<hh", v, v) for v in (int(12000 * math.sin(2 * math.pi * 523 * i / 44100)) for i in range(88200))))
' build/music-root/arcane/home/music/a.wav
for e in mp3 ogg flac; do cp "jaudio/tests/fixtures/tagged.$e" "build/music-root/arcane/home/music/more/$e.$e"; done
head -c 3000 /dev/urandom > build/music-root/arcane/home/music/more/bad.mp3
for look in glass classic; do
  echo "style $look" > build/music-root/arcane/system/appearance.txt
  rm -f "build/music-$look.img"
  jfs/target/release/mkjfs "build/music-$look.img" build/music-root >/dev/null
done
for look in "" classic; do
  n=music${look:+-$look}
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=3 BOOT_SOUND=build/$n.wav BOOT_DISK=build/music-${look:-glass}.img boot build/arcane.img "$n" \
    $(keys "go music") pause4 "shot:$n-list" home ret pause8 \
    home ret pause1 audioplay pause1 audioplay pause0.5 alt-tab pause0.5 audiostop pause1 "shot:$n-behind" \
    alt-tab pause1 r r end up ret pause1 spc pause1 "shot:$n-held"
  serial_has "$n" "sound: AC'97, 48000 Hz"
  if python3 tools/check-sound.py "build/$n.wav" 523+300+6300:3650-3950 523:300-1900 523:300-2500 300+6300:500-2800 > "build/$n.check"; then cat "build/$n.check"
  else cat "build/$n.check"; ok=0; fi
  same_box "$n-list" "$n-held" 200 200 180 180 not
  if grep -q "jinxed panic" "build/$n.serial" 2>/dev/null; then echo "FAIL [$n] unexpected panic"; ok=0; fi
done
for look in "" classic; do
  n=monitor${look:+-$look}
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/music-${look:-glass}.img boot build/arcane.img "$n" \
    $(keys "go spin" "go monitor") pause8 "shot:$n-all" s p i n down delete pause1 "shot:$n-ask" ret pause2 "shot:$n-ended" \
    alt-tab pause1 $(keys "tasks" "echo only these" "cat .music/settings.txt") pause1
  same_box "$n-all" "$n-ask" 220 525 300 70 not
  serial_has "$n" "repeat one"
  if grep -q "only these" "build/$n.serial" && ! grep -q "ready *spin\|running *spin" "build/$n.serial"; then echo "PASS [$n] spin ended"
  else echo "FAIL [$n] spin still runs"; ok=0; fi
  if grep -q "jinxed panic" "build/$n.serial" 2>/dev/null; then echo "FAIL [$n] unexpected panic"; ok=0; fi
done
for look in "" classic; do
  n=calc${look:+-$look}
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/music-${look:-glass}.img boot build/arcane.img "$n" \
    $(keys "go calc") pause4 $(keys "0.1+0.2" "*7/3" "sqrt(2)") 2 shift-equal 2 pause1 "shot:$n" shift-slash ret pause1 "shot:$n-wrong" \
    esc $(keys "19.99*3") ctrl-c alt-tab pause1 e c h o spc ctrl-shift-v ret pause1
  serial_has "$n" "echo 59.97"
  same_box "$n" "$n-wrong" 500 200 300 100 not
  if grep -q "jinxed panic" "build/$n.serial" 2>/dev/null; then echo "FAIL [$n] unexpected panic"; ok=0; fi
done

# sound-hda: the same with an HD Audio card, as PCs have.
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_SOUND=build/sound-hda.wav BOOT_SOUND_CARD=hda BOOT_DISK=build/arcane-disk.img boot build/arcane.img sound-hda \
  $(keys "run beep 440 500") pause1 $(keys "go beep 660 4500" "run beep 880 1000") pause2 \
  $(keys "run beep 300 5000") pause1 ctrl-c pause1 $(keys "run tune c e g") pause1
serial_has sound-hda "sound: HD Audio, 48000 Hz"
if python3 tools/check-sound.py build/sound-hda.wav 440:400-600 660+880:4000-5000 300:300-3000 \
     262+330+392:600-900 > build/sound-hda.check; then cat build/sound-hda.check
else cat build/sound-hda.check; ok=0; fi
if grep -q "jinxed panic" build/sound-hda.serial 2>/dev/null; then echo "FAIL [sound-hda] unexpected panic"; ok=0; fi

# hostile: programs that attack the kernel, on their own disk.
rm -rf build/hostile-root && cp -r build/root build/hostile-root
hp=build/hostile-root/arcane/system/programs
build/jxrun build/jlc3.jx tests/hostile/bomb.jl "$hp/bomb.jx"
build/jxrun build/jlc3.jx tests/hostile/swarm.jl "$hp/swarm.jx"
for f in flags regs x87; do nasm -f bin -i tests/hostile/ -o "$hp/$f.jx" "tests/hostile/$f.asm"; done
build/jxrun build/jlc3.jx tests/hostile/hog.jl "$hp/hog.jx"
build/jxrun build/jlc3.jx tests/hostile/plant.jl "$hp/plant.jx"
rm -f build/hostile-disk.img
jfs/target/release/mkjfs build/hostile-disk.img build/hostile-root >/dev/null
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_DISK=build/hostile-disk.img boot build/arcane.img hostile $(keys "go swarm") pause3 $(keys "tasks" "stop 2" "tasks" \
  "go x87" "run hello" "run flags" "ls" "run regs" "run bomb" "tasks" \
  "run hog" "run hog" "run hog" "run hog" "run hog" "run hog" "run hog" "run hog" "run plant" "where")
n=$(grep -c "^flags ok$" build/hostile.serial 2>/dev/null)
if [ "$n" = 2 ]; then echo "PASS [hostile] a program's direction flag does not reach the kernel"
else echo "FAIL [hostile] 'flags ok' printed $n times, expected 2"; ok=0; fi
serial_has hostile "notes.txt  pictures/  welcome.txt"
serial_has hostile "registers kept"
serial_has hostile "x87 kept"
n=$(grep -cE "^\[[0-9]+\] x87 done$" build/hostile.serial 2>/dev/null)
if [ "$n" = 1 ]; then echo "PASS [hostile] x87 ends well"; else echo "FAIL [hostile] no 'x87 done'"; ok=0; fi
n=$(grep -cE "^ +[0-9]+  [a-z]+ +swarm$" build/hostile.serial 2>/dev/null)
# As many as the memory lets jinxed have (1023 at most), told at the start.
most=$(sed -n 's/^tasks: on (\([0-9]*\) at once.*/\1/p' build/hostile.serial); most=${most:-0}
if [ "$most" -ge 80 ] && [ "$n" -ge $((most - 1)) ] && [ "$n" -le "$most" ]; then echo "PASS [hostile] swarm fills the table ($n)"
else echo "FAIL [hostile] swarm listed $n times, expected $most or one less"; ok=0; fi
if sed -n '/^jsh> stop 2/,/^jsh> go x87/p' build/hostile.serial | grep -qE "^ +[0-9]+  [a-z]+ +swarm$"
then echo "FAIL [hostile] swarm copies left after stop"; ok=0
else echo "PASS [hostile] stop ends every copy of swarm"; fi
serial_has hostile "bomb: table full at depth $((most - 1))"
serial_has hostile "bomb: every copy ended"
n=$(grep -cE "^ +[0-9]+  [a-z]+ +bomb$" build/hostile.serial 2>/dev/null)
if [ "$n" = 0 ]; then echo "PASS [hostile] no task left behind by bomb"
else echo "FAIL [hostile] $n bomb tasks left"; ok=0; fi
n=$(grep -c "^hog ok$" build/hostile.serial 2>/dev/null)
if [ "$n" = 8 ]; then echo "PASS [hostile] memory comes back after each program"
else echo "FAIL [hostile] 'hog ok' printed $n times, expected 8"; ok=0; fi
serial_has hostile "/arcane/system/programs/hello.jx -1"
serial_has hostile "/arcane/system/services/evil.txt -1"
serial_has hostile "/arcane/system/x.txt -1"
serial_has hostile "/arcane/home/planted.txt 0"
serial_has hostile "jsh> where"
if grep -q "jinxed panic" build/hostile.serial 2>/dev/null; then echo "FAIL [hostile] unexpected panic"; ok=0; fi


# protections: what the CPU offers to keep programs (and jinxed) to what is
# theirs, tried by tests/linux/protect.c and tests/hostile/protect.asm: with
# all of it, with a CPU of each kind, and with one that has none.
mkdir -p build/linux-tests
musl-gcc -static-pie -O2 -Wall -o build/linux-tests/protect tests/linux/protect.c
gcc -m32 -static-pie -O2 -Wall -pthread -o build/linux-tests/x32 tests/linux/i386/x32.c 2>/dev/null
rm -rf build/protect-root && cp -r build/root build/protect-root
pp=build/protect-root/arcane/home
cp build/linux-tests/protect "$pp/"
[ ! -e build/linux-tests/x32 ] || cp build/linux-tests/x32 "$pp/"
for n in 1 2 3 4 5; do nasm -DTRY=$n -f bin -i tests/hostile/ -o "$pp/try$n.jx" tests/hostile/protect.asm; done
rm -f build/protect-disk.img
jfs/target/release/mkjfs build/protect-disk.img build/protect-root >/dev/null
for cpu in max:yes:yes:yes Haswell:yes:yes:no EPYC:yes:yes:no qemu64:yes:no:no qemu64,-nx:no:no:no; do
  IFS=: read -r model nx avx umip <<<"$cpu"
  name=protections-${model//,/}
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=150 BOOT_CPU=$model BOOT_DISK=build/protect-disk.img boot build/arcane.img "$name" $(keys "run ./protect") until:umip pause1 \
    $(keys "run ./protect data") pause1 $(keys "run try1" "run try2" "run try3" "run try4" "run try5") pause1 $(keys "run ./x32") pause3 $(keys "where")
  serial_has "$name" "protect: ok (nx $nx, avx $avx, umip $umip)"
  [ ! -e "$pp/x32" ] || serial_has "$name" "i386: ok"
  for n in 1 2 3 4 5; do serial_has "$name" "protect: tries $n"; done
  # What is written and run at once, on a CPU that can't tell: 1, 2 and 4.
  through=$(grep -c "^protect: went through" "build/$name.serial")
  jumps=$(grep -c "program crashed: jump to memory that is not code" "build/$name.serial")
  want="0 5"; [ $nx = yes ] || want="3 0"
  if [ "$through $jumps" = "$want" ]; then echo "PASS [$name] stopped where it can be"
  else echo "FAIL [$name] $through went through, $jumps jumps stopped, expected $want"; ok=0; fi
  serial_has "$name" "jsh> where"
  if grep -q "jinxed panic" "build/$name.serial"; then echo "FAIL [$name] unexpected panic"; ok=0; fi
done

# linux: Linux programs (tests/linux, built with musl-gcc -static-pie and
# Rust's musl target, and dynamically linked against musl's libc.so) on
# their own disk, with 2 GiB of memory: arguments and exit code, memory
# (lazy pages, a read-only page, address 0, a program that wants it all,
# 1.5 GiB past jinxed's first GiB), files, time, keyboard input, Ctrl+C, SSE
# and FS kept per program, calls of the wrong kind ended; threads, fork,
# exec, wait, pipes, shared libraries and dlopen, a fork bomb.
tools/build-linux-tests.sh build/linux-tests >/dev/null
rm -rf build/linux-root && cp -r build/root build/linux-root
lp=build/linux-root/arcane/home/linux
mkdir -p "$lp" && cp build/linux-tests/* "$lp/"
# glibc programs: ours, and Ubuntu's bash, ls and grep from the host.
if [ -d build/glibc-root ]; then
  cp -r build/glibc-root/. build/linux-root/arcane/linux/
  for b in /bin/bash /bin/ls /usr/bin/grep; do cp "$b" "$lp/"; done
  for l in libtinfo.so.6 libselinux.so.1 libpcre2-8.so.0; do
    cp -L "/lib/x86_64-linux-gnu/$l" build/linux-root/arcane/linux/lib/x86_64-linux-gnu/
  done
  cp tests/linux/glibc/gnu.sh "$lp/"
fi
for f in lxcall xmm; do nasm -f bin -i tests/hostile/ -o "$lp/$f.jx" "tests/hostile/$f.asm"; done
# A dynamic program whose loader is not there.
python3 -c '
import sys
b = open(sys.argv[1], "rb").read().replace(b"/lib/ld-musl-x86_64.so.1", b"/lib/ld-nope-x86_64.so.1")
open(sys.argv[2], "wb").write(b)' "$lp/dynamic" "$lp/noloader"
rm -f build/linux-disk.img
jfs/target/release/mkjfs --free 40 build/linux-disk.img build/linux-root >/dev/null
# shellcheck disable=SC2046
BOOT_TIMEOUT=240 BOOT_UNTIL=60 BOOT_EXTRA="-m 2G" BOOT_WAIT=5 BOOT_DISK=build/linux-disk.img boot build/arcane.img linux $(keys "cd linux" "run ./hello a b" \
  "run memory grow" "run memory ro" "run memory null" "run time" "run ./files" "run more" "run signals" "run kill" "run links" "run notify" "run calls") until:run:by:its:descriptor pause2 \
  $(keys "go mapped") until:file:mapped $(keys "echo new words > mapped.txt") pause1 $(keys "echo and more >> mapped.txt") pause3 $(keys "cat mapped.txt") \
  $(keys "run rusty") pause2 \
  $(keys "run upper" "abc" "arcane") ctrl-d pause1 $(keys "echo b then a | run upper | sort" "echo from a file > up.txt" "run upper < up.txt") pause1 $(keys "run upper" "xyz") pause1 ctrl-c pause1 \
  $(keys "go regs 1" "go regs 2" "go xmm" "run lxcall" "run int4a" "run fixed f" "run low" "run dynamic d" "run noloader" "run dl") \
  pause3 $(keys "run memory hog") pause10 $(keys "run ./hello again" "run attack hole" "run attack tables") pause5 \
  $(keys "run attack huge") pause3 $(keys "go attack fszero" "run attack fsvictim") pause4 $(keys "tasks")
for line in "hello from linux: argc=3 argv[1]=a HOME=/arcane/home" "in pieces: café 5 €" "program exited with code 3" \
  "memory: grow ok" "memory: writing to a read-only page" "memory: reading address 0" \
  "program crashed: page fault at" "(address 0x0)" "time: ok (Linux 6.1.0-arcane on arcane" "files: ok" "rust: ok (1 args" \
  "more: /lib kept" "more: ok" "signals: ok" "kill: ok" "links: ok" "notify: ok" "calls: ok" "calls: run by its descriptor: yes" "mapped: ok" "New words" \
  "ABC" "ARCANE" "upper: end" "B THEN A" "FROM A FILE" "XYZ" "program stopped" "regs: ok 1" "regs: ok 2" "xmm kept" \
  "program crashed: Linux system call from an arcane program" "program crashed: arcane system call from a Linux program" \
  "hello from linux: argc=2 argv[1]=f HOME=/arcane/home" "run: low: this program wants a fixed address arcane does not have (build it with -static-pie)" \
  "hello from linux: argc=2 argv[1]=d HOME=/arcane/home" "run: noloader: the loader this program needs is not on arcane" \
  "greet: hello arcane, from a shared library" "dl: ok (7 14)" \
  "memory: taking all I can" "run: not enough memory" \
  "hello from linux: argc=2 argv[1]=again" "attack: hole ok" "attack: tables ok" "attack: huge ok" "attack: fs ok"; do
  serial_has linux "$line"
done
for bad in "regs: lost" "xmm lost" "memory: the write went through" "lxcall: jinxed answered" "int4a: jinxed answered" "dl: wrong"; do
  if grep -qF "$bad" build/linux.serial 2>/dev/null; then echo "FAIL [linux] serial has '$bad'"; ok=0
  else echo "PASS [linux] serial lacks '$bad'"; fi
done
if grep -q "jinxed panic" build/linux.serial 2>/dev/null; then echo "FAIL [linux] unexpected panic"; ok=0; fi
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_EXTRA="-m 2G" BOOT_WAIT=5 BOOT_DISK=build/linux-disk.img boot build/arcane.img linux-procs $(keys "cd linux" \
  "run threads") pause4 $(keys "run threads exit") pause2 $(keys "run procs") pause6 \
  $(keys "run share") pause10 $(keys "run procs bomb") pause6 $(keys "run attack2 tls" "run attack2 killparent") until:goes:on pause2 \
  $(keys "run attack2 unmapwrite") until:unmapwrite:ok pause1 $(keys "run attack2 threadcrash") pause2 $(keys "run attack2 pollmem") until:pollmem:ok pause1 \
  $(keys "tasks" "run memory big") pause10 $(keys "run memory big") pause10 $(keys "ls /arcane/home" "tasks")
for line in "threads: ok (8 threads, total 160000)" "threads: ending from a thread" "program exited with code 7" \
  "procs: exec ok (two three, env yes, kept 1, closed 1)" "hello from linux: argc=2 argv[1]=spawned" \
  "procs: ok (sum 1001000)" "share: ok" "procs: fork refused after 1022 (errno 11)" "program killed by signal 9" \
  "memory: big ok (1536 MiB)" "memory: 1162 MiB more for programs" \
  "attack2: tls ok (errno 22)" "attack2: parent stopped, child goes on" "attack2: unmapwrite ok" \
  "threads: timer ok" "attack2: pollmem ok" \
  "program crashed: page fault at" "linux: emptied /tmp (2 files)"; do
  serial_has linux-procs "$line"
done
n=$(grep -c "^memory: big ok" build/linux-procs.serial 2>/dev/null)
if [ "$n" = 2 ]; then echo "PASS [linux-procs] 1.5 GiB twice: high memory comes back"
else echo "FAIL [linux-procs] 'memory: big ok' printed $n times, expected 2"; ok=0; fi
for bad in "threads: wrong" "failed" "procs: wait gave" "procs: crash gave" "attack2: tls accepted"; do
  if grep -qF "$bad" build/linux-procs.serial 2>/dev/null; then echo "FAIL [linux-procs] serial has '$bad'"; ok=0
  else echo "PASS [linux-procs] serial lacks '$bad'"; fi
done
# After the fork bomb and at the end, only jsh is left.
n=$(sed -n '/^jsh> tasks/,/^jsh> /p' build/linux-procs.serial | grep -cE "^ +[0-9]+  [a-z]+ +[a-z]+$")
if [ "$n" = 2 ]; then echo "PASS [linux-procs] no task left behind"
else echo "FAIL [linux-procs] tasks listed $n lines, expected 2 (jsh twice)"; ok=0; fi
serial_has linux-procs ".tabi/  chime.wav  documents/  downloads/  linux/  notes.txt  pictures/"
if grep -q "jinxed panic" build/linux-procs.serial 2>/dev/null; then echo "FAIL [linux-procs] unexpected panic"; ok=0; fi

# linux-gnu: programs built against glibc (the GNU C library) as most
# Linux programs are, with the host's glibc loader and libc.so.6: our
# test, then Ubuntu's bash running a script that uses ls and grep. Then
# i386 programs (32-bit, gcc -m32): static, and with the i386 glibc; and
# the attacks 32-bit support opened.
if [ -d build/glibc-root ]; then
  # shellcheck disable=SC2046
  BOOT_EXTRA="-m 2G" BOOT_WAIT=5 BOOT_DISK=build/linux-disk.img boot build/arcane.img linux-gnu $(keys "cd linux" "run gnu") pause5 \
    $(keys "run bash gnu.sh") pause20 $(keys "run x32 a b") pause6 $(keys "run x32dyn") pause6 $(keys "run attack3") pause4 $(keys "tasks")
  for line in "gnu: glibc 2.39, argc=1" "gnu: ok" "bash: 5." "1 2 3" "grep counted 1" "ld-linux-x86-64.so.2" \
    "status 3" "trapped USR1" "subshell 4" "bash: ok" "i386: 32-bit, argc=3, env" "i386: 32-bit, argc=1, env" "attack3: ok"; do
    serial_has linux-gnu "$line"
  done
  n=$(grep -c "^i386: ok" build/linux-gnu.serial 2>/dev/null)
  if [ "$n" = 2 ]; then echo "PASS [linux-gnu] i386 static and dynamic"
  else echo "FAIL [linux-gnu] 'i386: ok' printed $n times, expected 2"; ok=0; fi
  if grep -qF "not supported" build/linux-gnu.serial; then echo "FAIL [linux-gnu] a call is missing"; ok=0
  else echo "PASS [linux-gnu] no missing call"; fi
fi

# linux-calls: what sandboxes, debuggers and databases ask of Linux: seccomp
# filters, ptrace, System V and POSIX things to share, locks that outlive
# their owner, and what the Linux Test Project found; each with arguments
# meant to hurt.
# shellcheck disable=SC2046
BOOT_TIMEOUT=200 BOOT_UNTIL=60 BOOT_EXTRA="-m 1G" BOOT_WAIT=3 BOOT_DISK=build/linux-disk.img boot build/arcane.img linux-calls $(keys "cd linux" "run sandbox") until:no:namespaces \
  $(keys "run trace") until:seize:ok $(keys "run ipc") until:signals:in:order $(keys "run edges") until:edges:settings $(keys "tasks")
for line in "sandbox: rejects ok" "sandbox: answers ok" "sandbox: traps ok" "sandbox: kills ok" "sandbox: strict ok" "sandbox: threads ok" "sandbox: inherits ok" "sandbox: many ok" \
  "sandbox: again ok" "sandbox: no namespaces ok" "trace: calls ok" "trace: memory ok" "trace: breakpoint ok" "trace: signals ok" "trace: events ok" \
  "trace: hostile ok" "trace: attach ok" "trace: seize ok" "ipc: shared memory ok" "ipc: semaphores ok" "ipc: messages ok" "ipc: queues ok" "ipc: locks ok" \
  "ipc: signals in order ok" "ipc: left behind ok" "ipc: packets ok" "edges: past the end ok" "edges: emptied ok" "edges: arguments ok" "edges: family ok" \
  "edges: files ok" "edges: settings ok"; do
  serial_has linux-calls "$line"
done
if grep -q "jinxed panic\|FAILED" build/linux-calls.serial 2>/dev/null; then echo "FAIL [linux-calls] a panic or a failure"; ok=0; fi
n=$(sed -n '/^jsh> tasks/,/^jsh> /p' build/linux-calls.serial | grep -cE "^ +[0-9]+  [a-z]+ +[a-z]+$")
if [ "$n" = 1 ]; then echo "PASS [linux-calls] no task left behind"
else echo "FAIL [linux-calls] tasks listed $n lines, expected 1 (jsh)"; ok=0; fi

# ltp: the system call tests of the Linux Test Project (tools/make-ltp.sh
# fetches and builds them; without them this part is skipped). Those named in
# tests/linux/ltp/passes must pass. LTP_LINES="FROM TO": only that part of the list.
if [ -x build/ltp/root/bin/getpid01 ]; then
  rm -rf build/ltp-disk && cp -r build/root build/ltp-disk
  mkdir -p build/ltp-disk/arcane/home/linux
  cp -al build/ltp/root build/ltp-disk/arcane/linux/ltp
  cp -r build/ltp/root/lib build/ltp/root/lib64 build/ltp-disk/arcane/linux/
  # (`system` looks for the shell there.)
  mkdir -p build/ltp-disk/arcane/linux/bin && cp build/ltp/root/bin/{sh,cp} build/ltp-disk/arcane/linux/bin/
  cp build/linux-tests/ltprun build/ltp-disk/arcane/home/linux/
  jfs/target/release/mkjfs --links --free 400 build/ltp-disk.img build/ltp-disk >/dev/null
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=${LTP_TIMEOUT:-7200} BOOT_UNTIL=${LTP_TIMEOUT:-7200} BOOT_EXTRA="-m 2G" BOOT_WAIT=2 BOOT_DISK=build/ltp-disk.img boot build/arcane.img ltp \
    $(keys "run linux/ltprun /ltp/tests 60 ${LTP_LINES:-}") until:ltp:all:done $(keys "tasks")
  rm -rf build/ltp-disk build/ltp-disk.img
  grep -a "^ltp: all:" build/ltp.serial
  if grep -aq "jinxed panic" build/ltp.serial; then echo "FAIL [ltp] panic"; ok=0; fi
  n=0
  while read -r name; do
    if [ -n "${LTP_LINES:-}" ] && ! grep -aqE "^ltp: [A-Z]+ $name " build/ltp.serial; then continue; fi
    grep -aq "^ltp: PASS $name " build/ltp.serial && n=$((n + 1)) || { echo "FAIL [ltp] $name does not pass any more"; ok=0; }
  done < tests/linux/ltp/passes
  echo "PASS [ltp] $n of those that must pass did"
else
  echo "SKIP [ltp] no tests (tools/make-ltp.sh makes them)"
fi

# wayland: Linux programs with windows on the desktop, through jinxed's
# compositor and the real libwayland-client (tools/update-wayland.sh): a
# test client (keymap, keys, pointer, frames, the close button), two of
# weston's programs, then sockets, memfds and epoll.
if [ -f build/linux-tests/wltest ]; then
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_EXTRA="-m 1G" BOOT_WAIT=3 BOOT_DISK=build/linux-disk.img boot build/arcane.img wayland \
    $(keys "cd linux" "run wltest") pause3 a shift-b pause1 meta_l pause1 meta_l pause1 $(mouse 300,250 click shot:wl-window 502,134 click pause2 640,400) \
    $(keys "run /arcane/system/wayland/weston-simple-shm") pause3 shot:wl-shm esc pause2 \
    $(keys "run /arcane/system/wayland/weston-simple-damage") pause3 shot:wl-damage $(mouse 482,134 click pause2 640,400) \
    $(keys "run wltest stubborn") pause3 $(mouse 502,134 click pause1 502,134 click pause2) \
    $(keys "run sockets" "tasks")
  for line in "wl: close ignored" "wl: cut off" "wl: keymap ok (44385 bytes)" "wl: keymap write refused" "wl: configure 1200x720 activated" "wl: keys here" \
    "wl: key 30 down" "wl: key 30 up" "wl: key 42 down" "wl: mods 1 0" "wl: key 48 down" "wl: key 125 up" "wl: pointer in" \
    "wl: button 0x110" "wl: close asked" "simple-shm exiting" "sockets: ok (fd passed, shared memory, names, epoll waited" \
    "sockets: guards ok (closed while sending: refused)" "sockets: packets ok" "sockets: edges ok" "sockets: late entries ok" "sockets: select ok"; do
    serial_has wayland "$line"
  done
  n=$(grep -oE "^wl: done after [0-9]+ frames, 1 clicks" build/wayland.serial | grep -oE "[0-9]+ frames" | cut -d' ' -f1)
  if [ "${n:-0}" -ge 20 ]; then echo "PASS [wayland] $n frames"
  else echo "FAIL [wayland] ${n:-no} frames, expected 20 or more"; ok=0; fi
  # The click turned the client's top band red; the windows closed.
  pixel wl-window 300 160 e0301e
  pixel wl-shm 320 280 1b1b1b not
  n=$(sed -n '/^jsh> tasks/,/^jsh> /p' build/wayland.serial | grep -cE "^ +[0-9]+  [a-z]+ +[a-z]+$")
  if [ "$n" = 1 ]; then echo "PASS [wayland] no client left behind"
  else echo "FAIL [wayland] tasks listed $n lines, expected 1 (jsh)"; ok=0; fi
  if grep -q "jinxed panic" build/wayland.serial 2>/dev/null; then echo "FAIL [wayland] unexpected panic"; ok=0; fi
  # The browser from the menu, where jifox is on the disk (the test client in
  # its place, its window 4 s late): it comes in front, jsh goes on working,
  # and a second click brings its window back instead of starting another.
  mkdir -p build/linux-root/arcane/linux/usr/bin
  cp build/linux-tests/wltest build/linux-root/arcane/linux/usr/bin/jifox
  jfs/target/release/mkjfs build/jifox-test-disk.img build/linux-root >/dev/null
  rm build/linux-root/arcane/linux/usr/bin/jifox
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_EXTRA="-m 1G" BOOT_WAIT=2 BOOT_DISK=build/jifox-test-disk.img boot build/arcane.img wayland-jifox \
    $(mouse 40,780 click 100,558 click pause8 a 40,780 click 60,657 click pause1 40,780 click 100,558 click pause5 b q)
  for line in "jsh> go /arcane/linux/usr/bin/jifox" "wl: key 30 down" "wl: keys gone" "wl: key 48 down"; do
    serial_has wayland-jifox "$line"
  done
  n=$(grep -c "^wl: connected" build/wayland-jifox.serial)
  if [ "$n" = 1 ]; then echo "PASS [wayland-jifox] started once"
  else echo "FAIL [wayland-jifox] started $n times"; ok=0; fi
  # The French layout: its own keymap, with AltGr as its third level. (The
  # keys are QEMU's, US ones: z types w.)
  printf 'region 1\nkeyboard fr\n' > build/linux-root/arcane/system/region.txt
  jfs/target/release/mkjfs build/wayland-fr-disk.img build/linux-root >/dev/null
  rm build/linux-root/arcane/system/region.txt
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_EXTRA="-m 1G" BOOT_WAIT=2 BOOT_DISK=build/wayland-fr-disk.img boot build/arcane.img wayland-fr \
    $(keys "cd linux" "run zltest") pause3 alt_r-0 pause1 $(mouse 502,134 click)
  serial_has wayland-fr "wl: keymap ok (46536 bytes)"
  serial_has wayland-fr "wl: mods 128 0"
else
  echo "FAIL [wayland] no build/linux-tests/wltest (no Wayland packages?)"; ok=0
fi

# vulkan: Vulkan on the CPU (Mesa's lavapipe, tools/make-vulkan.sh): the
# Vulkan loader finds the device, then vkcube draws 30 frames in a window
# through jinxed's compositor and ends.
if [ -d build/vulkan/root ]; then
  rm -rf build/vulkan-disk-root && cp -r build/linux-root build/vulkan-disk-root
  cp -r build/vulkan/root/. build/vulkan-disk-root/arcane/linux/
  rm -f build/vulkan-disk.img
  jfs/target/release/mkjfs build/vulkan-disk.img build/vulkan-disk-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=200 BOOT_VGA=std BOOT_EXTRA="-m 2G" BOOT_WAIT=3 BOOT_DISK=build/vulkan-disk.img boot build/arcane.img vulkan \
    $(keys "run /arcane/linux/usr/bin/vulkaninfo --summary") pause8 \
    $(keys "run /arcane/linux/usr/bin/vkcube --wsi wayland --c 30") until:Selected:GPU pause12 shot:vk-1 pause3 shot:vk-2 pause60 \
    $(keys "tasks")
  for line in "deviceName         = llvmpipe" "driverName         = llvmpipe" "VK_KHR_wayland_surface" \
    "Selected GPU 0: llvmpipe"; do
    serial_has vulkan "$line"
  done
  # The cube turns: the part of its window outside jsh's changes.
  if python3 -c '
import sys
from PIL import Image, ImageChops
box = (540, 530, 900, 700)
a, b = (Image.open(f"build/vk-{n}.ppm").convert("RGB").crop(box) for n in (1, 2))
sys.exit(0 if ImageChops.difference(a, b).getbbox() and len(a.getcolors(1 << 20)) > 50 else 1)' 2>/dev/null
  then echo "PASS [vulkan] the cube turns"
  else echo "FAIL [vulkan] no cube turning"; ok=0; fi
  n=$(sed -n '/^jsh> tasks/,/^jsh> /p' build/vulkan.serial | grep -cE "^ +[0-9]+  [a-z]+ +[a-z]+$")
  if [ "$n" = 1 ]; then echo "PASS [vulkan] vkcube ended"
  else echo "FAIL [vulkan] tasks listed $n lines, expected 1 (jsh)"; ok=0; fi
  if grep -qF "not supported" build/vulkan.serial; then echo "FAIL [vulkan] a call is missing"; ok=0
  else echo "PASS [vulkan] no missing call"; fi
  if grep -q "jinxed panic" build/vulkan.serial 2>/dev/null; then echo "FAIL [vulkan] unexpected panic"; ok=0; fi
else
  echo "FAIL [vulkan] no build/vulkan/root (run tools/make-vulkan.sh)"; ok=0
fi

# gl: OpenGL (Mesa, tools/make-gl.sh) with the host's GPU, through virtio-gpu
# and the render node: calls with nonsense in them and what programs leave
# (tests/linux/drm.c), a triangle drawn and read back, weston's client in a
# window of the desktop while another program draws for ever and is killed.
# Without such a GPU there is no node, and Mesa draws on the CPU.
if [ -d build/gl/root ] && command -v xvfb-run import >/dev/null; then
  mkdir -p build/linux-tests && musl-gcc -static-pie -O2 -Wall -o build/linux-tests/drm tests/linux/drm.c
  rm -rf build/gl-disk-root && cp -r build/root build/gl-disk-root
  cp -r build/gl/root/. build/gl-disk-root/arcane/linux/ && cp build/linux-tests/drm build/gl-disk-root/arcane/home/
  jfs/target/release/mkjfs build/gl-disk.img build/gl-disk-root >/dev/null && rm -rf build/gl-disk-root
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=240 BOOT_VGA=gl BOOT_EXTRA="-m 1G" BOOT_WAIT=1 BOOT_DISK=build/gl-disk.img boot build/arcane.img gl \
    $(keys "run drm") until:drm:ok $(keys "run /arcane/linux/usr/bin/gltest") until:triangle:ok \
    $(keys "go /arcane/linux/usr/bin/gltest forever") pause4 $(keys "run /arcane/linux/usr/bin/weston-simple-egl") until:frames:in xshot:gl-window \
    esc pause2 $(keys "tasks") pause1 $(keys "kill 17") pause3 $(keys "run /arcane/linux/usr/bin/gltest" "tasks") pause12
  for line in "the host's GPU can draw for programs" "drm: a texture went to the GPU and back" "drm: shared between files" "drm: nonsense refused" "drm: ok" \
    "gl: virgl (" "frames in 5 seconds"; do
    serial_has gl "$line"
  done
  n=$(grep -c "gl: triangle ok" build/gl.serial)
  if [ "$n" = 2 ]; then echo "PASS [gl] another program draws after one was killed"
  else echo "FAIL [gl] $n triangles, expected 2"; ok=0; fi
  # The three corners' colours are pure ones, nothing else on the desktop.
  if python3 -c '
import sys
from PIL import Image
px = list(Image.open("build/gl-window.ppm").convert("RGB").getdata())
near = lambda c: sum(all(abs(a - b) < 40 for a, b in zip(p, c)) for p in px)
sys.exit(0 if all(near(c) > 40 for c in ((255, 0, 0), (0, 255, 0), (0, 0, 255))) else 1)' 2>/dev/null
  then echo "PASS [gl] the triangle is in its window"
  else echo "FAIL [gl] no triangle in a window"; ok=0; fi
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=120 BOOT_VGA=std BOOT_EXTRA="-m 1G" BOOT_DISK=build/gl-disk.img boot build/arcane.img gl-none \
    $(keys "run drm none" "run /arcane/linux/usr/bin/gltest") until:triangle:ok
  serial_has gl-none "drm: none here"
  serial_has gl-none "gl: llvmpipe ("
  serial_has gl-none "gl: triangle ok"
  for f in gl gl-none; do
    if grep -q "jinxed panic" "build/$f.serial" 2>/dev/null; then echo "FAIL [$f] unexpected panic"; ok=0; fi
  done
else
  echo "FAIL [gl] no build/gl/root (run tools/make-gl.sh) or no xvfb-run"; ok=0
fi

# wine: Windows programs through Wine (tools/make-wine.sh): a console
# program, then one with a window on the desktop through Wine's Wayland
# driver, then Direct3D 11 through DXVK. Wine waits only 10 s for its
# desktop (explorer), too little in QEMU without KVM: "window.exe keep"
# starts it first. A window in front takes the keys: the next command is
# typed once window.exe has closed.
if [ -d build/wine/root ] && command -v x86_64-w64-mingw32-gcc >/dev/null; then
  rm -rf build/wine-root && cp -r build/root build/wine-root
  cp -r build/wine/root/. build/wine-root/arcane/linux/
  rm -rf build/wine-root/arcane/linux/root/.wine
  cp -a build/wine/root/root/.wine build/wine-root/arcane/home/.wine
  mkdir -p build/wine-root/arcane/home/win
  x86_64-w64-mingw32-gcc -O2 -o build/wine-root/arcane/home/win/hello.exe tests/windows/hello.c
  x86_64-w64-mingw32-gcc -O2 -o build/wine-root/arcane/home/win/window.exe tests/windows/window.c -lgdi32
  x86_64-w64-mingw32-gcc -O2 -o build/wine-root/arcane/home/win/d3d.exe tests/windows/d3d.c -ld3d11 -ldxgi -ld3dcompiler_47 -luuid
  rm -f build/wine-disk.img
  jfs/target/release/mkjfs --links build/wine-disk.img build/wine-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_TIMEOUT=1500 BOOT_UNTIL=400 BOOT_EXTRA="-m 2G" BOOT_WAIT=3 BOOT_DISK=build/wine-disk.img boot build/arcane.img wine \
    $(keys "cd win" "run /arcane/linux/usr/bin/wine hello.exe a b") until:win%:ok pause15 \
    $(keys "go /arcane/linux/usr/bin/wine window.exe keep 1200") until:desktop:kept pause5 \
    $(keys "run /arcane/linux/usr/bin/wine window.exe 60") until:window:painted pause5 shot:wine-window until:window:closed pause15 \
    $(keys "run /arcane/linux/usr/bin/wine d3d.exe 60") until:presented:30:frames pause2 shot:wine-d3d
  for line in "win: hello from Windows, argc=3, file 'jinxed', ${ARCANE_SMP:-1} cpu" "win: ok" "win: desktop kept" "win: window painted 412x166" \
      "win: d3d11 on llvmpipe" "win: d3d11 shaders compiled" "win: d3d11 presented 30 frames"; do
    serial_has wine "$line"
  done
  # Direct3D 11 (DXVK on lavapipe) draws the triangle: its colours blend
  # from rose to red to beige, hundreds of shades no other window has.
  n=$(python3 -c '
import sys
from PIL import Image
print(len({p for p in Image.open(sys.argv[1]).convert("RGB").getdata() if p[0] > 150 and p[0] > p[1] + 20 and p[0] > p[2] + 10}))' build/wine-d3d.ppm 2>/dev/null)
  if [ "${n:-0}" -ge 100 ]; then echo "PASS [wine] Direct3D 11 draws the triangle ($n shades)"
  else echo "FAIL [wine] no Direct3D 11 triangle (${n:-no} shades)"; ok=0; fi
  # The window's red band (c83a3a) is on the screen.
  n=$(python3 -c '
import sys
from PIL import Image
print(sum(1 for p in Image.open(sys.argv[1]).convert("RGB").getdata() if p == (0xc8, 0x3a, 0x3a)))' build/wine-window.ppm 2>/dev/null)
  if [ "${n:-0}" -ge 2000 ]; then echo "PASS [wine] the window is shown ($n red pixels)"
  else echo "FAIL [wine] the window is not shown (${n:-no} red pixels)"; ok=0; fi
  if grep -q "jinxed panic" build/wine.serial 2>/dev/null; then echo "FAIL [wine] unexpected panic"; ok=0; fi
else
  echo "FAIL [wine] no build/wine/root or mingw (run tools/make-wine.sh)"; ok=0
fi

# login: a disk with an account (ari, password arcane-test). The desktop
# waits behind the login; a wrong password turns the field red and keys
# wait 2 s; programs and jsh cannot read the account file. Then the same in
# text mode, where jyu asks for the password.
rm -rf build/login-root && cp -r build/root build/login-root
build/jxrun build/jlc3.jx tests/login/peek.jl build/login-root/arcane/system/programs/peek.jx
python3 -c '
import hashlib, sys
salt = bytes(range(16))
h = hashlib.pbkdf2_hmac("sha256", b"arcane-test", salt, 200000).hex()
open(sys.argv[1], "w").write(f"arcane account 1\nname ari\nrounds 200000\nsalt {salt.hex()}\nhash {h}\n")' \
  build/login-root/arcane/system/account.txt
# The accent chosen in the settings: blue in place of red.
printf 'accent 3a7bd5\nstyle classic\n' > build/login-root/arcane/system/appearance.txt
rm -f build/login-disk.img
jfs/target/release/mkjfs build/login-disk.img build/login-root >/dev/null
cp build/login-disk.img build/login-text-disk.img
cp build/login-disk.img build/login-session-disk.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/login-disk.img boot build/arcane.img login shot:login-box \
  $(keys "wrongpass") pause3 shot:login-wrong pause3 $(keys "arcane-test") pause4 \
  $(keys "run peek" "cat /arcane/system/account.txt" "jfetch") shot:login-jfetch $(mouse 40,780 click shot:login-menu)
# The panel on the right; the picture in two colours (blue for rose).
pixel login-box 830 230 261c38
pixel login-box 820 400 54486a
pixel login-box 850 380 857799
pixel login-box 860 440 a99ac4
colours_in login-box 0 0 800 700 232323 3a7bd5 c9b98f
pixel login-wrong 850 380 3a7bd5
serial_has login "jsh> run peek"
serial_has login "peek: refused"
serial_has login "cat: this file is private"
serial_has login "ari@arcane"
serial_has login "theme: dark / #3a7bd5"
if grep -q "hash\|salt" build/login.serial; then echo "FAIL [login] jfetch shows the account file"; ok=0
else echo "PASS [login] jfetch shows only the name"; fi
pixel login-menu 200 319 161020
if grep -q "wrongpass" build/login.serial; then echo "FAIL [login] the password reached jsh"; ok=0
else echo "PASS [login] the password never reaches jsh"; fi
# shellcheck disable=SC2046
BOOT_WAIT=2 BOOT_DISK=build/login-text-disk.img boot build/arcane.img login-text $(keys "help") pause6 \
  $(keys "arcane-test") pause4 $(keys "help")
serial_has login-text "login: wrong password"
serial_has login-text "login: ok"
n=$(grep -c "^jsh> help" build/login-text.serial 2>/dev/null)
if [ "$n" = 1 ]; then echo "PASS [login-text] jsh runs nothing before the password"
else echo "FAIL [login-text] 'jsh> help' seen $n times, expected 1"; ok=0; fi
serial_has login-text "arcane login: ari"
# login-session: "Session: desktop >" turns to jyu alone, the password goes
# in and the Log in button is clicked: jyu fills the screen, no desktop.
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/login-session-disk.img boot build/arcane.img login-session \
  $(mouse 860,515 click shot:login-session-text a r c a n e minus t e s t 1000,450 click pause4) $(keys "help") shot:login-session
serial_has login-session "login: ok"
serial_has login-session "login: text session"
serial_has login-session "jsh> help"
pixel login-session 640 790 161020 not
pixel login-session 5 5 000000

# login-size: the window of the host changes at the login, then in a text
# session: both are in the middle of the new screen.
cp build/login-disk.img build/login-size-disk.img
rm -f build/login-size.vnc
# shellcheck disable=SC2046
BOOT_VGA=virtio BOOT_EXTRA="-vnc unix:build/vnc.sock" BOOT_WAIT=2 BOOT_DISK=build/login-size-disk.img boot build/arcane.img login-size \
  vnc:size:1024:768 pause2 shot:login-small $(mouse 732,499 click) a r c a n e minus t e s t ret pause4 \
  vnc:size:1920:1080 pause2 $(keys "help") shot:login-large
serial_has login-size "login: text session"
serial_has login-size "jsh> help"
shot_size login-small 1024 768
shot_size login-large 1920 1080
colours_in login-small 0 0 640 700 232323 3a7bd5 c9b98f
# 80x25 cells, twice as large: 1280x800 in the middle.
colours_in login-large 320 140 1280 800 000000 dddddd
pixel login-large 300 500 000000
if grep -q "jinxed panic" build/login-size.serial 2>/dev/null; then echo "FAIL [login-size] unexpected panic"; ok=0; fi

# lock: Super+L, and lock in the menu, put the login back, where only the
# password opens the desktop again and nothing typed reaches jsh; the
# settings' account page changes the password, for the lock and for the
# next start.
if [ ! -f build/login-disk.img ]; then echo "FAIL [lock] run the login part too"; ok=0; else
new="n e w minus o n e"
# shellcheck disable=SC2046,SC2086
BOOT_TIMEOUT=170 BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/login-disk.img boot build/arcane.img lock $(keys "arcane-test") pause4 \
  meta_l-l pause1 shot:lock-box meta_l-tab pause1 meta_l-spc pause2 meta_l-2 pause1 meta_l-left pause1 shot:lock-keys $(keys "help") pause6 $(keys "arcane-test") pause4 shot:lock-open $(keys "where") \
  $(mouse 302,782 click pause1 240,377 click pause1 640,400) $(keys "guess") pause6 shot:lock-wrong $(keys "arcane-test") pause4 \
  $new ret $new ret pause4 shot:lock-changed $(mouse 240,377 40,780 click 32,738 click pause1 shot:lock-menu) \
  $(keys "arcane-test") pause6 $new ret pause4 meta_l-l pause1
n=$(grep -c "^login: locked" build/lock.serial 2>/dev/null)
if [ "$n" = 3 ]; then echo "PASS [lock] locked with the keys and the menu"
else echo "FAIL [lock] locked $n times, expected 3"; ok=0; fi
n=$(grep -c "^login: ok" build/lock.serial 2>/dev/null)
if [ "$n" = 3 ]; then echo "PASS [lock] opened by the password, then by the new one"
else echo "FAIL [lock] opened $n times, expected 3"; ok=0; fi
n=$(grep -c "^login: wrong password" build/lock.serial 2>/dev/null)
if [ "$n" = 2 ]; then echo "PASS [lock] not by another, nor by the old one"
else echo "FAIL [lock] $n wrong passwords, expected 2"; ok=0; fi
serial_has lock "settings: password changed"
serial_has lock "jsh> where"
if grep -q "jsh> help\|arcane-test\|new-one\|guess" build/lock.serial; then echo "FAIL [lock] a password reached jsh"; ok=0
else echo "PASS [lock] nothing typed there reaches jsh"; fi
pixel lock-box 830 230 261c38
same_box lock-box lock-keys 0 0 1280 700
pixel lock-open 640 790 161020
pixel lock-menu 830 230 261c38
# shellcheck disable=SC2046,SC2086
BOOT_VGA=std BOOT_DISK=build/login-disk.img boot build/arcane.img lock2 $new ret pause4 $(keys "whoami")
serial_has lock2 "login: ok"
serial_has lock2 "jsh> whoami"
# In glass, with a window that goes on changing half under the panel.
printf 'style glass\n' > build/login-root/arcane/system/appearance.txt
rm -f build/lock-glass-disk.img
jfs/target/release/mkjfs build/lock-glass-disk.img build/login-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/lock-glass-disk.img boot build/arcane.img lock-glass $(keys "arcane-test") pause4 \
  $(keys "go monitor") pause4 shot:lock-glass-open meta_l-l pause1 shot:lock-glass-1 pause5 shot:lock-glass-2
serial_has lock-glass "login: locked"
same_box lock-glass-open lock-glass-1 830 230 350 340 not
same_box lock-glass-1 lock-glass-2 0 40 1280 760
if grep -q "jinxed panic" build/lock.serial build/lock-glass.serial 2>/dev/null; then echo "FAIL [lock] unexpected panic"; ok=0; fi
fi

# partition: the disk of an installed arcane, an MBR with the EFI partition
# and jfs from sector 34816 (the login disk's files); jinxed finds the jfs
# partition (BIOS boot, text mode: jyu asks for the password). The same
# disk without its account file lets no one in.
part_disk() {
  python3 -c '
import struct, sys
disk = bytearray(128 << 20)
def entry(kind, start, n):
    return bytes([0, 0xFE, 0xFF, 0xFF, kind, 0xFE, 0xFF, 0xFF]) + struct.pack("<II", start, n)
disk[446:478] = entry(0xEF, 2048, 32768) + entry(0x4A, 34816, len(disk) // 512 - 34816)
disk[510:512] = b"\x55\xaa"
jfs = open(sys.argv[1], "rb").read()
disk[34816 * 512:34816 * 512 + len(jfs)] = jfs
open(sys.argv[2], "wb").write(disk)' "$1" "$2"
}
part_disk build/login-text-disk.img build/part-disk.img
part_disk build/arcane-disk.img build/part-noaccount.img
# shellcheck disable=SC2046
BOOT_WAIT=2 BOOT_DISK=build/part-disk.img boot build/arcane.img partition $(keys "arcane-test") pause4 \
  $(keys "ls /arcane/system/programs" "write /arcane/home/p.txt kept")
# shellcheck disable=SC2046
BOOT_WAIT=2 BOOT_DISK=build/part-disk.img boot build/arcane.img partition2 $(keys "arcane-test") pause4 \
  $(keys "cat /arcane/home/p.txt")
serial_has partition "disk: $(disk_mib) MiB, $(disk_files 2) files (partition 2)"
serial_has partition "paint.jx"
serial_has partition2 "kept"
# shellcheck disable=SC2046
BOOT_DISK=build/part-noaccount.img boot build/arcane.img partition-noaccount $(keys "ls")
serial_has partition-noaccount "arcane login: (damaged)"
screen_has partition-noaccount "arcane login: the account file is damaged - no one can log in"
if grep -q "^jsh> ls" build/partition-noaccount.serial; then echo "FAIL [partition-noaccount] jsh ran"; ok=0
else echo "PASS [partition-noaccount] jsh runs nothing"; fi

# install: arcane.iso (UEFI, as a CD) installs itself on a blank 128 MiB IDE
# disk: French, disk, account (ari, arcane-test), install, done. Then that disk
# boots alone: the login, the files on the disk, and a change that stays.
rm -f build/target.img && truncate -s 128M build/target.img
password="a r c a n e minus t e s t"
# shellcheck disable=SC2046,SC2086
BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="-drive format=raw,file=build/target.img,if=ide,index=1" \
  boot build/arcane.img install right tab right tab right right shot:install-region ret shot:install-disk ret pause1 a r i tab $password tab $password \
  shot:install-account ret pause3 shot:install-going pause30 shot:install-done
serial_has install "installer: ata0, 128 MiB, QEMU HARDDISK"
serial_has install "installer: starting"
serial_has install "region: uk Europe/Paris"
serial_has install "installer: region saved"
serial_has install "installer: done"
pixel install-disk 991 478 48b4dc
pixel install-done 991 478 48b4dc
if grep -q "arcane-test" build/install.serial; then echo "FAIL [install] the password reached the serial port"; ok=0
else echo "PASS [install] the password stays out of the log"; fi
# shellcheck disable=SC2046
BOOT_EFI=disk BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img installed shot:installed-login \
  $(keys "arcane-test") pause4 $(keys "ls /arcane/system/programs" "write /arcane/home/p.txt kept" "cat /arcane/system/region.txt" "cat nothing")
serial_has installed "files: on the disk"
serial_has installed "$(disk_files 2) files (partition 2)"
serial_has installed "keyboard: on (UK (QWERTY))"
serial_has installed "time zone: Europe/Paris"
serial_has installed "language french"
serial_has installed "cat : introuvable : nothing"
serial_has installed "login: ok"
serial_has installed "paint.jx"
pixel installed-login 830 230 261c38
# shellcheck disable=SC2046
BOOT_EFI=disk BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img installed2 $(keys "arcane-test") pause4 \
  $(keys "cat /arcane/home/p.txt")
serial_has installed2 "kept"

# install-glass: the same install and login as they come, in liquid glass, by
# the mouse where it can, then closed by the red light: its shots are to be
# looked at too (build/ig-*.ppm).
rm -rf build/ig-root && cp -r build/root build/ig-root && rm build/ig-root/arcane/system/appearance.txt
password="a r c a n e minus t e s t"
rm -f build/ig-disk.img build/target-glass.img && truncate -s 128M build/target-glass.img
jfs/target/release/mkjfs build/ig-disk.img build/ig-root >/dev/null
python3 tools/make-iso.py build/ig.iso build/esp/EFI/BOOT/BOOTX64.EFI build/esp/ARCANE/JINXED.BIN build/ig-disk.img build/iso.bin build/mbr.bin
# shellcheck disable=SC2046,SC2086
BOOT_ISO=build/ig.iso BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_TIMEOUT=150 BOOT_EXTRA="-drive format=raw,file=build/target-glass.img,if=ide,index=1" \
  boot build/arcane.img install-glass right pause1 shot:ig-region $(mouse 951,490 click pause1 shot:ig-disk 951,490 click a r i tab $password tab a b c \
    shot:ig-account ret pause1 shot:ig-wrong $password ret until:region:saved pause1 shot:ig-going until:done pause3 shot:ig-done 284,171 click pause3)
serial_has install-glass "installer: done"
serial_has install-glass "installer: closed"
# The step chosen, in the list at the left; the light, the red word.
for n in region:0 disk:1 account:2 going:3 done:4; do pixel_near "ig-${n%:*}" 390 $((236 + 34 * ${n#*:})) 327d97; done
pixel ig-done 284 171 ff5f57
pixel ig-going 284 171 65708f
# shellcheck disable=SC2046
BOOT_TARGET=build/target-glass.img BOOT_EFI=disk BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img login-glass \
  shot:ig-login x ret pause3 shot:ig-login-wrong $(keys "arcane-test") pause4 $(keys "cat /arcane/system/region.txt")
serial_has login-glass "login: wrong password"
serial_has login-glass "login: ok"
serial_has login-glass "language french"
if grep -q "jinxed panic\|^glass: \|installer: failed" build/install-glass.serial build/login-glass.serial; then
  echo "FAIL [install-glass] a panic, no glass or a failed install"; ok=0; fi
rm -rf build/ig-root build/ig-disk.img build/ig.iso build/target-glass.img

# install-update: that disk has an arcane now: the installer offers to update
# it, with nothing to type. The account, the user's files and the region
# stay, and a program that was missing is back.
# shellcheck disable=SC2046
BOOT_EFI=disk BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img update-before $(keys "arcane-test") pause4 \
  $(keys "rm /arcane/system/programs/paint.jx" "ls /arcane/system/programs")
# shellcheck disable=SC2046,SC2086
BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="-drive format=raw,file=build/target.img,if=ide,index=1" \
  boot build/arcane.img install-update ret pause1 shot:install-update-disk ret pause30 shot:install-update-done
serial_has install-update "installer: arcane is on ata0"
serial_has install-update "installer: update"
serial_has install-update "installer: done"
if grep -q "installer: region saved" build/install-update.serial; then echo "FAIL [install-update] it installed anew"; ok=0; fi
# shellcheck disable=SC2046
BOOT_EFI=disk BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img updated $(keys "arcane-test") pause4 \
  $(keys "ls /arcane/system/programs" "cat /arcane/home/p.txt")
serial_has updated "login: ok"
serial_has updated "keyboard: on (UK (QWERTY))"
serial_has updated "kept"
serial_has updated "paint.jx"
if grep -q "paint.jx  " build/update-before.serial; then echo "FAIL [install-update] paint was not deleted"; ok=0; fi
if grep -q "jinxed panic" build/update-before.serial build/install-update.serial build/updated.serial; then echo "FAIL [install-update] unexpected panic"; ok=0; fi

# install-sata, install-nvme: the same install from arcane.iso onto a SATA
# disk (AHCI) and onto an NVMe disk, as most PCs have; then each starts
# from its disk, and a file written there is still there at the next start.
for kind in sata nvme; do
  rm -f build/target-$kind.img && truncate -s 128M build/target-$kind.img
done
# shellcheck disable=SC2046,SC2086
BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$(sata_disk build/target-sata.img)" \
  boot build/arcane.img install-sata tab right tab right right ret shot:install-sata-disk ret pause1 a r i tab $password tab $password \
  ret pause3 pause30
# shellcheck disable=SC2046,SC2086
BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$(nvme_disk build/target-nvme.img)" \
  boot build/arcane.img install-nvme tab right tab right right ret shot:install-nvme-disk ret pause1 a r i tab $password tab $password \
  ret pause3 pause30
serial_has install-sata "installer: sata0, 128 MiB, QEMU HARDDISK"
serial_has install-nvme "installer: nvme0, 128 MiB, QEMU NVMe Ctrl"
for kind in sata nvme; do
  serial_has install-$kind "installer: done"
  # shellcheck disable=SC2046
  BOOT_EFI=$kind BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img installed-$kind \
    $(keys "arcane-test") pause4 $(keys "write /arcane/home/p.txt kept on $kind")
  serial_has installed-$kind "files: on the disk"
  serial_has installed-$kind "$(disk_files 2) files (partition 2)"
  serial_has installed-$kind "login: ok"
  # shellcheck disable=SC2046
  BOOT_EFI=$kind BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img installed-$kind-2 \
    $(keys "arcane-test") pause4 $(keys "cat /arcane/home/p.txt") pause1 shot:installed-$kind
  serial_has installed-$kind-2 "kept on $kind"
  if grep -q "jinxed panic\|^panic:" build/installed-$kind.serial build/installed-$kind-2.serial; then
    echo "FAIL [installed-$kind] unexpected panic"; ok=0
  fi
done

# files-sata, files-nvme: arcane's files on a SATA disk and on an NVMe disk,
# with no install. jlc's source comes in and the compiler goes out in
# transfers of many sectors: right in arcane, and on the disk itself.
for kind in sata nvme; do
  cp build/arcane-disk.img build/files-$kind.img
  # shellcheck disable=SC2046
  BOOT_DISK=none BOOT_WAIT=20 BOOT_EXTRA="$(${kind}_disk build/files-$kind.img)" boot build/arcane.img files-$kind \
    $(keys "run jlc /arcane/system/source/jlc.jl j2.jx" "run same j2.jx /arcane/system/programs/jlc.jx")
  serial_has files-$kind "files, on ${kind}0"
  if grep -q "^same$" build/files-$kind.serial; then echo "PASS [files-$kind] jlc compiled itself"
  else echo "FAIL [files-$kind] jlc did not compile itself"; ok=0; fi
  if python3 -c 'import sys; d, f = (open(p, "rb").read() for p in sys.argv[1:]); sys.exit(0 if d.count(f) == 2 else 1)' \
    build/files-$kind.img build/jlc3.jx
  then echo "PASS [files-$kind] the new file is on the disk as written"
  else echo "FAIL [files-$kind] the new file is not on the disk as written"; ok=0; fi
  if grep -q "jinxed panic" build/files-$kind.serial; then echo "FAIL [files-$kind] unexpected panic"; ok=0; fi
done

# usb-files: arcane's files on a USB disk, with no other disk. usb-damaged:
# the same USB disk, and a SATA disk whose jfs file table is damaged:
# arcane does not take the USB disk in its place.
usb_files="-device qemu-xhci -drive if=none,id=ud,format=raw,file=build/usb-files.img -device usb-storage,drive=ud"
cp build/arcane-disk.img build/usb-files.img
# shellcheck disable=SC2046,SC2086
BOOT_DISK=none BOOT_EXTRA="$usb_files" boot build/arcane.img usb-files $(keys "ls")
serial_has usb-files "disk: $(disk_mib) MiB, $(disk_files) files, on usb0"
serial_has usb-files ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
cp build/arcane-disk.img build/damaged.img
printf 'z' | dd of=build/damaged.img bs=1 seek=1023 conv=notrunc status=none
# shellcheck disable=SC2046,SC2086
BOOT_DISK=none BOOT_EXTRA="$(sata_disk build/damaged.img) $usb_files" boot build/arcane.img usb-damaged $(keys "ls")
serial_has usb-damaged "disk: damaged file table - files are kept in memory only"
if grep -q "on usb0" build/usb-damaged.serial; then echo "FAIL [usb-damaged] the USB disk was taken"; ok=0
else echo "PASS [usb-damaged] the USB disk was not taken"; fi

# install-usb: arcane started from its USB stick puts itself on a USB disk.
# The stick is not offered (it holds arcane's ISO); the USB disk is. Then
# arcane starts from the USB disk, and a file written there stays.
rm -f build/target-usb.img && truncate -s 128M build/target-usb.img
# shellcheck disable=SC2046,SC2086
BOOT_EFI=usb BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="-drive if=none,id=ud,format=raw,file=build/target-usb.img -device usb-storage,drive=ud" \
  boot build/arcane.img install-usb tab right tab right right ret shot:install-usb-disk ret pause1 a r i tab $password tab $password \
  ret pause3 pause40
serial_has install-usb "usb: xHCI, 8 ports, 0 keyboards, 0 mice, 0 hubs, 2 disks"
serial_has install-usb "installer: usb1, 128 MiB, QEMU QEMU HARDDISK"
if grep -q "installer: usb0" build/install-usb.serial; then echo "FAIL [install-usb] the stick is offered"; ok=0
else echo "PASS [install-usb] the stick is not offered"; fi
serial_has install-usb "installer: done"
# shellcheck disable=SC2046
BOOT_EFI=usbdisk BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img installed-usb \
  $(keys "arcane-test") pause4 $(keys "write /arcane/home/p.txt kept on usb")
serial_has installed-usb "$(disk_files 2) files (partition 2), on usb0"
serial_has installed-usb "login: ok"
# shellcheck disable=SC2046
BOOT_EFI=usbdisk BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img installed-usb-2 \
  $(keys "arcane-test") pause4 $(keys "cat /arcane/home/p.txt") pause1 shot:installed-usb
serial_has installed-usb-2 "kept on usb"
if grep -q "jinxed panic\|^panic:" build/install-usb.serial build/installed-usb.serial build/installed-usb-2.serial; then
  echo "FAIL [installed-usb] unexpected panic"; ok=0
fi
# installed-mixed: arcane on the SATA disk, and a blank NVMe disk too, which
# is looked at first: arcane starts from the disk that holds it.
rm -f build/blank-nvme.img && truncate -s 128M build/blank-nvme.img
BOOT_EFI=sata BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$(nvme_disk build/blank-nvme.img)" boot build/arcane.img installed-mixed
serial_has installed-mixed "(partition 2), on sata0"

# install-choice: an NVMe disk and a SATA disk; the disk step lists both,
# the NVMe one first, and Down chooses the SATA one. arcane goes there, the
# NVMe disk is left as it was, and arcane starts from the SATA disk.
rm -f build/target-sata.img build/blank-nvme.img
truncate -s 128M build/target-sata.img build/blank-nvme.img
printf 'not arcane' | dd of=build/blank-nvme.img conv=notrunc status=none
# shellcheck disable=SC2046,SC2086
BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$(nvme_disk build/blank-nvme.img) $(sata_disk build/target-sata.img)" \
  boot build/arcane.img install-choice tab right tab right right ret pause1 down shot:install-choice-disk ret pause1 \
  a r i tab $password tab $password ret pause3 pause30
serial_has install-choice "installer: nvme0, 128 MiB, QEMU NVMe Ctrl"
serial_has install-choice "installer: sata0, 128 MiB, QEMU HARDDISK"
serial_has install-choice "installer: done"
pixel install-choice-disk 462 330 a99ac4
pixel install-choice-disk 462 300 000000
if python3 -c 'import sys; d = open("build/blank-nvme.img", "rb").read(); sys.exit(0 if d[:10] == b"not arcane" and not any(d[10:]) else 1)'
then echo "PASS [install-choice] the NVMe disk is left as it was"
else echo "FAIL [install-choice] the NVMe disk was written to"; ok=0; fi
BOOT_EFI=sata BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$(nvme_disk build/blank-nvme.img)" boot build/arcane.img installed-choice
serial_has installed-choice "(partition 2), on sata0"
for s in install installed installed2; do
  if grep -q "jinxed panic" "build/$s.serial" 2>/dev/null; then echo "FAIL [$s] unexpected panic"; ok=0; fi
done

# install-small: a 32 MiB disk is too small; next stays off.
rm -f build/small.img && truncate -s 32M build/small.img
BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="-drive format=raw,file=build/small.img,if=ide,index=1" \
  boot build/arcane.img install-small down right right tab tab q w shift-1 shot:region-fr ret pause1 a r i ret
serial_has install-small "installer: ata0, 32 MiB"
serial_has install-small "region: fr UTC"
pixel install-small 912 478 3a3050
if grep -q "installer: starting" build/install-small.serial; then echo "FAIL [install-small] it started"; ok=0
else echo "PASS [install-small] nothing starts"; fi

# net: the e1000 card on QEMU's user network (arcane 10.0.2.15, the host
# 10.0.2.2, its name server 10.0.2.3), and a web server on the host.
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory tests/net >/dev/null 2>&1 &
web=$!
sleep 1
# shellcheck disable=SC2046
BOOT_WAIT=4 BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img net $(keys "net" "run ping 10.0.2.2" \
  "run get http://10.0.2.2:$port/hello.txt" "run get http://10.0.2.2:$port/hello.txt got.txt" "cat got.txt" \
  "run get http://10.0.2.2:$port/missing.txt" "run get http://nothing.invalid/" "run get https://10.0.2.2:$port/hello.txt" \
  "run get http://10.0.2.2:1/")
kill "$web" 2>/dev/null
serial_has net "network: e1000, 52:54:00:12:34:56"
serial_has net "network: 10.0.2.15, gateway 10.0.2.2, dns 10.0.2.3"
serial_has net "address: 10.0.2.15"
serial_has net "answer from 10.0.2.2 in "
serial_has net "4 of 4 answered"
serial_has net "hello from the host"
serial_has net "this came over tcp"
serial_has net "39 bytes saved in got.txt"
serial_has net "get: HTTP/1.0 404 File not found"
serial_has net "get: name not found"
serial_has net "get: secure connection failed"
serial_has net "get: connection refused"
if grep -q "jinxed panic" build/net.serial; then echo "FAIL [net] unexpected panic"; ok=0; fi

# net-e1000e, net-igb, net-virtio, net-rtl8139: the other cards jinxed knows, on the same
# network: an address, a ping over IPv4 and IPv6 (whose router finds arcane
# by multicast) and a file from the host. The cable is taken out and put
# in again before that.
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory tests/net >/dev/null 2>&1 &
web=$!
sleep 1
for card in e1000e:e1000e igb:igb virtio-net-pci:virtio-net rtl8139:rtl8139c+; do
  model=${card%%:*} name=${card#*:} s=net-${model%%-*}
  # shellcheck disable=SC2046
  BOOT_WAIT=4 BOOT_EXTRA="-nic user,id=box,model=$model" boot build/arcane.img "$s" until:gateway mon:set_link:box:off pause1 mon:set_link:box:on until:cable:in pause4 $(keys "net" "run ping 10.0.2.2" "run ping fec0::2") pause4 $(keys \
    "run get http://10.0.2.2:$port/hello.txt")
  serial_has "$s" "network: $name, 52:54:00:12:34:56"
  serial_has "$s" "network: 10.0.2.15, gateway 10.0.2.2, dns 10.0.2.3"
  serial_has "$s" ", no cable"
  serial_has "$s" ", cable in"
  serial_has "$s" "address: 10.0.2.15"
  serial_has "$s" "answer from 10.0.2.2 in "
  serial_has "$s" "answer from fec0::2 in "
  serial_has "$s" "hello from the host"
done
kill "$web" 2>/dev/null

# usb-net: a network device on USB (QEMU's speaks RNDIS, as Android phones
# do) plugged in while an e1000 is in use, on another network: it takes its
# place, pages come through it, and the e1000 is back once it is out.
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
mkdir -p build/usb-net-web && cp tests/net/hello.txt build/usb-net-web/
head -c 3000000 /dev/zero | tr '\0' 'j' > build/usb-net-web/big.txt
python3 -m http.server "$port" --bind 127.0.0.1 --directory build/usb-net-web >/dev/null 2>&1 &
web=$!
sleep 1
# shellcheck disable=SC2046
BOOT_WAIT=4 BOOT_EXTRA="-netdev user,id=n1 -device e1000,netdev=n1 -netdev user,id=n2,net=10.0.3.0/24 -device qemu-xhci,id=xhci" \
  boot build/arcane.img usb-net until:gateway $(keys "net") pause1 \
  mon:device_add:usb-net,bus=xhci.0,port=1,netdev=n2,id=u1 pause6 $(keys "net" "run ping 10.0.3.2") pause4 shot:usb-net-jyu \
  $(keys "run get http://10.0.3.2:$port/hello.txt" "run get http://10.0.3.2:$port/big.txt big.txt") pause10 \
  mon:device_del:u1 pause4 $(keys "run get http://10.0.2.2:$port/hello.txt back.txt" "net")
kill "$web" 2>/dev/null
serial_has usb-net "network: e1000, "
serial_has usb-net "network: now USB (RNDIS)"
serial_has usb-net "network: 10.0.3.15, gateway 10.0.3.2, dns 10.0.3.3"
serial_has usb-net "4 of 4 answered"
serial_has usb-net "hello from the host"
serial_has usb-net "3000000 bytes saved in big.txt"
serial_has usb-net "network: now e1000"
serial_has usb-net "bytes saved in back.txt"
if [ "$(grep -c "address: 10.0.2.15" build/usb-net.serial)" = 2 ]; then echo "PASS [usb-net] the first card is back"
else echo "FAIL [usb-net] the first card is not back"; ok=0; fi
if grep -q "jinxed panic" build/usb-net.serial; then echo "FAIL [usb-net] unexpected panic"; ok=0; fi
# The only card, there from the start, with a keyboard looked at after it.
# shellcheck disable=SC2046
BOOT_WAIT=4 BOOT_EXTRA="-netdev user,id=n1 -device qemu-xhci,id=xhci -device usb-net,bus=xhci.0,port=1,netdev=n1 -device usb-kbd,bus=xhci.0,port=2" \
  boot build/arcane.img usb-net-only $(keys "net" "run ping 10.0.2.2") pause4
serial_has usb-net-only "network: none"
serial_has usb-net-only "network: now USB (RNDIS)"
serial_has usb-net-only "address: 10.0.2.15"
serial_has usb-net-only "4 of 4 answered"

# usb_devices NAME...: starts tests/usb/devices.py with them; usb_redir NAME:
# QEMU's option for each, on "bus=...,port=..." given after.
usb_devices() {
  # Those of the last ones would say that these are there already.
  rm -f build/usbdev/*.sock
  python3 tests/usb/devices.py build/usbdev "$@" &
  usb_pid=$!
  for _ in $(seq 50); do [ -e "build/usbdev/${*: -1}.sock" ] && break; sleep 0.1; done
  sleep 0.2
}
usb_redir() { echo "-chardev socket,id=c-$1,path=build/usbdev/$1.sock ${2:+-device usb-redir,chardev=c-$1,id=$1,$2}"; }

# usb-adapters: Ethernet adapters with a chip of ASIX's (its own language) or
# Realtek's (its second configuration, CDC ECM), made of software
# (tests/usb/devices.py): an address, a ping, a page; and ASIX's know when
# their cable is out.
for one in ax179 ax772 r8153; do
  usb_devices "$one"
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=200 BOOT_EXTRA="-nic none -device qemu-xhci,id=x $(usb_redir "$one" bus=x.0,port=1)" \
    boot build/arcane.img "usb-$one" until:gateway $(keys "net" "run ping 10.9.0.1" "run get http://10.9.0.1/big big.txt") until:saved:in:big.txt \
    "usb:$one=out" pause2 "usb:$one=in" pause4 $(keys "run get http://10.9.0.1/ small.txt") pause3 "usb:$one=gone" pause2
  kill "$usb_pid"
  case $one in ax179) name=AX88179 ;; ax772) name=AX88772 ;; *) name=ECM ;; esac
  for line in "network: now USB ($name)" "network: 10.9.0.77, gateway 10.9.0.1" "4 of 4 answered" "320000 bytes saved in big.txt" "19 bytes saved in small.txt" "network: now none"; do
    serial_has "usb-$one" "$line"
  done
  if [ "$name" != ECM ]; then serial_has "usb-$one" "network: USB ($name), no cable"; serial_has "usb-$one" "network: USB ($name), cable in"; fi
  if grep -q "WRONG" "build/usbdev/$one.log"; then echo "FAIL [usb-$one] $(grep -m1 WRONG "build/usbdev/$one.log")"; ok=0; else echo "PASS [usb-$one] nothing wrong was asked"; fi
  if grep -q "jinxed panic" "build/usb-$one.serial"; then echo "FAIL [usb-$one] unexpected panic"; ok=0; fi
done

# net-clock: a PC whose clock says 2020 takes the time from a server on the
# host (clock.txt), once believed and once not (2019, before jinxed was made).
rm -rf build/clock-root && cp -r build/root build/clock-root
for t in "" 1546300800; do
  s=net-clock${t:+-old}
  uport=$(python3 -c 'import socket; s=socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
  # shellcheck disable=SC2086
  python3 tests/net/sntp.py "$uport" $t &
  sntp=$!
  printf 'clock 1\nserver 10.0.2.2 %s\n' "$uport" > build/clock-root/arcane/system/clock.txt
  rm -f build/clock-disk.img
  jfs/target/release/mkjfs build/clock-disk.img build/clock-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/clock-disk.img BOOT_EXTRA="-nic user,model=e1000 -rtc base=2020-01-01" boot build/arcane.img "$s" \
    $(keys "net")
  kill "$sntp" 2>/dev/null
done
serial_has net-clock "clock: 10.0.2.2 says $(date -u +%Y-%m-%d) "
if grep -qE "^clock: .*, [0-9]{9} s from this PC's clock: set" build/net-clock.serial; then echo "PASS [net-clock] the clock is set"
else echo "FAIL [net-clock] the clock is not set"; ok=0; fi
serial_has net-clock "notification: arcane: the clock was set"
serial_has net-clock-old "clock: 10.0.2.2 says 2019-01-01 00:00 UTC, too far back: not used"

# inet: a Linux program on the network through the socket API
# (tests/linux/inet.c): names from /etc/hosts and DNS, a non-blocking TCP
# connect and an HTTP reply through poll and epoll, 1 MiB checked byte by
# byte, a refused connection, UDP to an echo server on the host, 127.0.0.1.
# Needs the linux session's disk.
mkdir -p build/inet-www && cp tests/net/hello.txt build/inet-www/
python3 -c 'open("build/inet-www/big.bin", "wb").write(bytes(i * 7 % 251 for i in range(1 << 20)))'
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
uport=$(python3 -c 'import socket; s=socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory build/inet-www >/dev/null 2>&1 &
web=$!
python3 -c '
import socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("127.0.0.1", int(sys.argv[1])))
while True:
    d, a = s.recvfrom(2048)
    s.sendto(d, a)' "$uport" &
echo_server=$!
sleep 1
# shellcheck disable=SC2046
BOOT_WAIT=8 BOOT_DISK=build/linux-disk.img BOOT_EXTRA="-m 1G -nic user,model=e1000" boot build/arcane.img inet \
  $(keys "cd linux" "run inet $port $uport example.com")
kill "$web" "$echo_server" 2>/dev/null
serial_has inet "inet: nameserver 10.0.2.3"
serial_has inet "inet: 1 MiB in "
serial_has inet "inet: ok (http 226 bytes, refused, udp echo, loopback udp and tcp)"
# DNS goes out through QEMU to the host's name server: checked if the host
# itself can look the name up.
if getent hosts example.com >/dev/null 2>&1; then serial_has inet "inet: dns example.com is "
else serial_has inet "inet: dns example.com"; fi
if grep -q "jinxed panic\|not supported" build/inet.serial; then echo "FAIL [inet] a panic or a missing call"; ok=0; fi
# tls: HTTPS to servers on the host (openssl s_server) with the test
# chain of jinxed/src/x509/testdata; its root is trusted through
# /arcane/system/certs.pem. Servers: good (its leaf names 10.0.2.2), expired,
# for another name, and one with a certificate nobody signed.
t=jinxed/src/x509/testdata
rm -rf build/tls && mkdir -p build/tls
for c in leaf inter expired wrongname; do openssl x509 -inform der -in "$t/$c.der" -out "build/tls/$c.pem"; done
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -subj /CN=nobody \
  -addext subjectAltName=IP:10.0.2.2 -keyout build/tls/self.key -out build/tls/self.pem 2>/dev/null
rm -rf build/tls-root && cp -r build/root build/tls-root
cp "$t/root.pem" build/tls-root/arcane/system/certs.pem
rm -f build/tls-disk.img
jfs/target/release/mkjfs build/tls-disk.img build/tls-root >/dev/null
free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
servers=()
serve() { # serve PORT CERT KEY [CHAIN [MORE OPTIONS]]
  local port=$1 cert=$2 key=$3 chain=()
  [ -n "${4:-}" ] && chain=(-cert_chain "$4")
  shift 4 2>/dev/null || shift $#
  openssl s_server -quiet -www -tls1_3 -accept "127.0.0.1:$port" -cert "$cert" -key "$key" "${chain[@]}" "$@" \
    >/dev/null 2>&1 &
  servers+=($!)
}
p_good=$(free_port); serve "$p_good" build/tls/leaf.pem "$t/leaf.key" build/tls/inter.pem
p_aes=$(free_port); serve "$p_aes" build/tls/leaf.pem "$t/leaf.key" build/tls/inter.pem -ciphersuites TLS_AES_128_GCM_SHA256
p_old=$(free_port); serve "$p_old" build/tls/expired.pem "$t/expired.key" build/tls/inter.pem
p_name=$(free_port); serve "$p_name" build/tls/wrongname.pem "$t/wrongname.key" build/tls/inter.pem
p_self=$(free_port); serve "$p_self" build/tls/self.pem build/tls/self.key
p_cut=$(free_port)
python3 tests/net/tls-cut.py "$p_cut" build/tls/leaf.pem "$t/leaf.key" build/tls/inter.pem >/dev/null 2>&1 &
servers+=($!)
sleep 1
# shellcheck disable=SC2046
BOOT_WAIT=6 BOOT_DISK=build/tls-disk.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img tls $(keys \
  "run get https://10.0.2.2:$p_good/" "run get https://10.0.2.2:$p_good/ page.html" "run get https://10.0.2.2:$p_aes/" \
  "run get https://10.0.2.2:$p_old/" "run get https://10.0.2.2:$p_name/" "run get https://10.0.2.2:$p_self/" \
  "run get https://10.0.2.2:$p_cut/" "run rhello https 10.0.2.2 $p_good" "run rhello https 10.0.2.2 $p_old")
kill "${servers[@]}" 2>/dev/null
serial_has tls "New, TLSv1.3, Cipher is TLS_CHACHA20_POLY1305_SHA256"
serial_has tls "New, TLSv1.3, Cipher is TLS_AES_128_GCM_SHA256"
serial_has tls "bytes saved in page.html"
serial_has tls "get: certificate expired"
serial_has tls "get: certificate is for another name"
serial_has tls "get: certificate not trusted"
serial_has tls "get: the page was cut short"
# The same from a Rust program (jrt::net, TLS through jinxed).
if grep -qE "^rhello: https [0-9]+ bytes" build/tls.serial; then echo "PASS [tls] rhello read the page over HTTPS"
else echo "FAIL [tls] rhello read no page over HTTPS"; ok=0; fi
serial_has tls "rhello: HTTP/1.0 200 ok"
serial_has tls "rhello: https error certificate expired"
if grep -q "jinxed panic" build/tls.serial; then echo "FAIL [tls] unexpected panic"; ok=0; fi
# tls-weak: a CPU with no RDRAND (qemu64): no TLS keys from a guessable
# clock; the first connection is refused, plain HTTP still works.
p_good2=$(free_port); serve "$p_good2" build/tls/leaf.pem "$t/leaf.key" build/tls/inter.pem
sleep 1
# shellcheck disable=SC2046
BOOT_CPU=qemu64 BOOT_WAIT=3 BOOT_DISK=build/tls-disk.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img tls-weak \
  $(keys "run get https://10.0.2.2:$p_good2/")
kill "${servers[@]}" 2>/dev/null
serial_has tls-weak "tls: random numbers too weak yet (no RDRAND)"
serial_has tls-weak "get: secure connection failed"

# tabi: the web browser, on the desktop, HTTPS only. The test site
# (tests/net/tabi) is served over TLS with the test chain (trusted through
# certs.pem, as in tls); the page, its style sheet and the redirect load
# over HTTPS; EasyList blocks css/ads-top.css (it would make the title
# green) and hides .ad_banner. A plain HTTP server must get no request: an
# http address is opened as https. A server with an expired certificate
# gives the error page.
rm -f build/tabi-site.log build/tabi-plain.log
cat build/tls/leaf.pem build/tls/inter.pem > build/tls/chain.pem
cat build/tls/expired.pem build/tls/inter.pem > build/tls/old-chain.pem
p_site=$(free_port); p_plain=$(free_port); p_bad=$(free_port)
python3 tests/net/tabi/server.py "$p_site" build/tabi-site.log build/tls/chain.pem "$t/leaf.key" >/dev/null 2>&1 &
tabi_servers=($!)
python3 tests/net/tabi/server.py "$p_plain" build/tabi-plain.log >/dev/null 2>&1 &
tabi_servers+=($!)
python3 tests/net/tabi/server.py "$p_bad" build/tabi-site.log build/tls/old-chain.pem "$t/expired.key" >/dev/null 2>&1 &
tabi_servers+=($!)
sleep 1
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/tls-disk.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img tabi \
  $(keys "run tabi 10.0.2.2:$p_site/") pause12 shot:tabi-page \
  ctrl-l $(keys "10.0.2.2:$p_site/moved") pause4 shot:tabi-moved \
  ctrl-l $(keys "10.0.2.2:$p_site/search?q=arcane") pause4 shot:tabi-search \
  ctrl-l $(keys "http://10.0.2.2:$p_plain/") pause4 shot:tabi-plain \
  ctrl-l $(keys "10.0.2.2:$p_bad/") pause4 shot:tabi-bad \
  ctrl-l $(keys "about:search?engine=arcane&q=welcome") pause4 shot:tabi-files
kill "${tabi_servers[@]}" 2>/dev/null
if grep -qE "^tabi: [0-9]{6} blocker rules" build/tabi.serial; then echo "PASS [tabi] the blocker lists loaded"
else echo "FAIL [tabi] no blocker rules"; ok=0; fi
for line in "tabi: loaded https://10.0.2.2:$p_site/ 200" "tabi: blocked https://10.0.2.2:$p_site/css/ads-top.css" \
  "tabi: loaded https://10.0.2.2:$p_site/second.html 200" "tabi: loaded https://10.0.2.2:$p_site/search?q=arcane 200" \
  "tabi: picture https://10.0.2.2:$p_site/dot.svg 24x24" \
  "tabi: failed https://10.0.2.2:$p_plain/" "tabi: failed https://10.0.2.2:$p_bad/"; do
  serial_has tabi "$line"
done
for req in "GET /" "GET /style.css" "GET /moved" "GET /second.html" "GET /search?q=arcane"; do
  if grep -qxF "$req" build/tabi-site.log; then echo "PASS [tabi] the site got '$req' over HTTPS"
  else echo "FAIL [tabi] the site never got '$req'"; ok=0; fi
done
if grep -q "ads-top" build/tabi-site.log; then echo "FAIL [tabi] the blocked style sheet was fetched"; ok=0
else echo "PASS [tabi] the blocked style sheet was never fetched"; fi
if [ -s build/tabi-plain.log ]; then echo "FAIL [tabi] the plain HTTP server got a request"; ok=0
else echo "PASS [tabi] the plain HTTP server got nothing"; fi
# The title's blue comes from style.css (ads-top.css would make it green);
# the advert's row between the paragraph and the list stays blank.
pixel tabi-page 700 150 2050a0
if python3 -c '
import sys
from PIL import Image
p = Image.open("build/tabi-page.ppm").convert("RGB")
sys.exit(any(p.getpixel((x, y)) != (255, 255, 255) for y in range(230, 247) for x in range(87, 1260)))'
then echo "PASS [tabi] the advert is hidden"; else echo "FAIL [tabi] the advert shows"; ok=0; fi
pixel tabi-bad 373 175 47b1d9
# arcane search: the files in /arcane/home that hold the words (the list
# system call).
if grep -qE '^tabi: [1-9][0-9]* files hold "welcome"' build/tabi.serial; then echo "PASS [tabi] arcane search found files"
else echo "FAIL [tabi] arcane search found nothing"; ok=0; fi
if grep -q "jinxed panic\|^panic:" build/tabi.serial; then echo "FAIL [tabi] unexpected panic"; ok=0; fi

# early-keys: keys typed while jinxed starts do not leave the keyboard dead
# (text mode: the desktop's mouse start hides it). A large table, for a
# long start.
jfs/target/release/mkjfs --free 40 --table 65535 build/early-disk.img build/root >/dev/null
# shellcheck disable=SC2046
BOOT_MENU="ret $(printf 'x %.0s' $(seq 20))" BOOT_DISK=build/early-disk.img boot build/arcane.img early-keys pause5 ret $(keys "version")
serial_has early-keys "jsh> version"

# flat: Flatpak applications (apps/flat), from the small repository of
# tests/net/flat over HTTPS: found, installed with the runtime (a delta,
# and a large file by itself), there after a restart, removed. With
# Flathub's keys, the same repository is refused.
t=jinxed/src/x509/testdata
for c in leaf inter; do openssl x509 -inform der -in "$t/$c.der"; done > build/flat-chain.pem
p_flat=$(free_port)
python3 tests/net/flat/server.py "$p_flat" build/flat-chain.pem "$t/leaf.key" >/dev/null 2>&1 &
flat_server=$!
for keys_of in test flathub; do
  rm -rf build/flat-root && cp -r build/root build/flat-root
  cp "$t/root.pem" build/flat-root/arcane/system/certs.pem
  if [ "$keys_of" = test ]; then sed "s/PORT/$p_flat/" tests/net/flat/test.flatpakrepo
  else sed "s|^Url=.*|Url=https://10.0.2.2:$p_flat/|" root/arcane/system/flathub.flatpakrepo; fi \
    > build/flat-root/arcane/system/flathub.flatpakrepo
  jfs/target/release/mkjfs --free 24 "build/flat-$keys_of.img" build/flat-root >/dev/null
done
hello=/arcane/flat/app/org.jiro.Hello
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_DISK=build/flat-test.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img flat $(keys \
  "run flat find hello" "run flat install org.jiro.Hello") pause10 $(keys "run flat install org.jiro.Hello") pause3
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_DISK=build/flat-test.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img flat-after $(keys \
  "run flat list" "find $hello" "go flat install org.jiro.Hello; run flat remove org.jiro.Hello") pause4 \
  $(keys "run flat remove org.jiro.Hello" "find /arcane/flat")
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_DISK=build/flat-flathub.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img flat-keys $(keys \
  "run flat install org.jiro.Hello" "ls /arcane") pause3
kill "$flat_server" 2>/dev/null
serial_has flat "app/org.jiro.Hello/x86_64/stable: installed"
serial_has flat "app/org.jiro.Hello/x86_64/stable: up to date"
serial_has flat-after "org.jiro.Hello  (runtime/org.jiro.Platform/x86_64/25.08)"
serial_has flat-after "files/bin/hi"
serial_has flat-after "flat: flat is already at work"
serial_has flat-after "org.jiro.Hello: removed"
serial_has flat-after "org.jiro.Platform 25.08: removed, nothing needs it"
if grep -qx "/arcane/flat/runtime/.*" build/flat-after.serial; then echo "FAIL [flat-after] the runtime left something"; ok=0; fi
serial_has flat-keys "flat: the repository's signature is not good: nothing was installed"
if grep -q "jinxed panic\|^panic:" build/flat.serial build/flat-after.serial build/flat-keys.serial; then
  echo "FAIL [flat] unexpected panic"; ok=0; fi

# apart: a Flatpak application (tests/linux/portal.c) run by flat: it sees
# its own files and the one named, not the user's others nor the network;
# on its bus, the settings, a file the user opens, one they save and a link, in
# the window of choose (the second comes behind: one window in front for
# each program jsh waits for). A script as the command (org.jiro.Hello).
tools/build-linux-tests.sh build/linux-tests >/dev/null
rm -rf build/apart-root && cp -r build/root build/apart-root
apart=build/apart-root/arcane/flat
c=$(printf '%064d' 0); v=${c:0:12}
for at in app/org.jiro.Portal app/org.jiro.Hello app/org.jiro.Loud app/org.jiro.Quiet runtime/org.jiro.Platform/25.08; do
  mkdir -p "$apart/$at/$v/files/bin" "$apart/$at/$v/files/lib" && printf '%s 1' "$c" > "$apart/$at/active"
done
for a in Portal:portal Hello:hello Loud:snd Quiet:snd; do
  printf '[Application]\nname=org.jiro.%s\nruntime=org.jiro.Platform/x86_64/25.08\ncommand=%s\n' "${a%:*}" "${a#*:}" \
    > "$apart/app/org.jiro.${a%:*}/$v/metadata"
done
printf '[Runtime]\nname=org.jiro.Platform\n' > "$apart/runtime/org.jiro.Platform/25.08/$v/metadata"
echo small > "$apart/runtime/org.jiro.Platform/25.08/$v/files/lib/small"
cp build/linux-tests/upper "$apart/runtime/org.jiro.Platform/25.08/$v/files/bin/upper"
cp build/linux-tests/portal "$apart/app/org.jiro.Portal/$v/files/bin/portal"
# Only one of these asks for sound.
printf '[Context]\nsockets=pulseaudio;\n' >> "$apart/app/org.jiro.Loud/$v/metadata"
for a in Loud Quiet; do cp build/linux-tests/snd "$apart/app/org.jiro.$a/$v/files/bin/snd"; done
printf '#!/usr/bin/upper\n' > "$apart/app/org.jiro.Hello/$v/files/bin/hello"
for f in secret other zz; do echo "$f text" > "build/apart-root/arcane/home/$f.txt"; done
echo given > build/apart-root/arcane/home/documents/given.txt
# Put there by an application that may write in the user's folder: they do
# not pass for arcane's.
for f in choose choose.jx flat flat.jx; do cp build/root/arcane/system/programs/hello.jx "build/apart-root/arcane/home/$f"; done
nasm -f bin -i tests/hostile/ -o build/apart-root/arcane/home/serves.jx tests/hostile/apart.asm
jfs/target/release/mkjfs build/apart.img build/apart-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/apart.img boot build/arcane.img apart $(keys "run flat run portal documents/given.txt") pause4 \
  pgdn pgdn shot:apart-open ret pause3 $(mouse 230,555 click) n e w dot t x t pause1 shot:apart-save ret pause3 \
  $(keys "cat documents/given.txt" "cat new.txt" "run flat run hello" "through a script") ctrl-d pause2 $(keys "echo given > two.txt" "run flat run portal two.txt") pause4 \
  esc pause2 $(keys "ls /arcane/flat" "echo given > two.txt" "run flat run portal two.txt link") pause4 shot:apart-link tab ret pause4 shot:apart-tabi
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=3 BOOT_SOUND=build/apart.wav BOOT_DISK=build/apart.img boot build/arcane.img apart-int $(keys "echo given > two.txt" "run flat run portal two.txt wait") pause3 ctrl-c pause2 \
  $(keys "ls /arcane/flat" "tasks" "run serves.jx" "run flat run loud play") pause3 $(keys "run flat run quiet play") pause2
for line in "portal: apart" "portal: chosen file:///arcane/home/zz.txt" "portal: read zz text" "portal: chosen file:///arcane/home/new.txt" \
  "portal: ok" "saved beside" "saved apart" "portal: left behind 2" "THROUGH A SCRIPT" "portal: failed: chosen" "portal: link 0" "app/  data/  runtime/"; do
  serial_has apart "$line"
done
serial_has apart-int "portal: caught ctrl+c"
serial_has apart-int "apart: only without the desktop"
serial_has apart-int "snd: mapped ok"
serial_has apart-int "snd: failed: stream (errno 2)"
if grep -q "jinxed panic\|^panic:\|ask-" build/apart.serial build/apart-int.serial; then echo "FAIL [apart] a panic, or a question left"; ok=0; fi

# net-cards: the less common cards QEMU has, each with an address, a ping, a
# short file and one of 3 MB, more than any of their rings holds. QEMU's
# rtl8139 is a C+: a test jinxed (old-8139) drives it as the older ones.
IMG=build/arcane-8139.img JINXED_FEATURES=old-8139 tools/build.sh >/dev/null || { echo "FAIL: old-8139 build"; exit 1; }
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
mkdir -p build/net-cards-web && cp tests/net/hello.txt build/net-cards-web/
head -c 3000000 /dev/zero | tr '\0' 'j' > build/net-cards-web/big.txt
python3 -m http.server "$port" --bind 127.0.0.1 --directory build/net-cards-web >/dev/null 2>&1 &
web=$!
sleep 1
for card in rtl8139:rtl8139 pcnet:pcnet vmxnet3:vmxnet3 tulip:tulip i82559er:i8255x ne2k_pci:ne2000; do
  model=${card%%:*} name=${card#*:} s=net-card-${card%%:*} img=build/arcane.img
  [ "$model" = rtl8139 ] && img=build/arcane-8139.img
  # shellcheck disable=SC2046
  BOOT_WAIT=2 BOOT_EXTRA="-nic user,model=$model" boot $img "$s" $(keys "run ping 10.0.2.2" \
    "run get http://10.0.2.2:$port/hello.txt" "run get http://10.0.2.2:$port/big.txt big.txt") pause12 $(keys "net" "run ping fec0::2") pause4
  serial_has "$s" "network: $name, 52:54:00:12:34:56"
  serial_has "$s" "network: 10.0.2.15, gateway 10.0.2.2, dns 10.0.2.3"
  serial_has "$s" "4 of 4 answered"
  serial_has "$s" "hello from the host"
  serial_has "$s" "3000000 bytes saved in big.txt"
  serial_has "$s" "answer from fec0::2 in "
  if grep -qE "^received: 2[0-9]{3} frames, 3[0-9]{3} KiB" "build/$s.serial"; then echo "PASS [$s] what came is counted"
  else echo "FAIL [$s] what came is not counted"; ok=0; fi
  if grep -q "jinxed panic" "build/$s.serial"; then echo "FAIL [$s] unexpected panic"; ok=0; fi
done
kill "$web" 2>/dev/null

# net-cable: the cable pulled and put back while a file comes slowly: it is
# seen, the address is asked for again and the file goes on. Then two cards:
# the network goes to the one that has a cable, and stays there; one that
# cannot tell; and one that the firmware left off.
for model in e1000 igb virtio-net-pci rtl8139 pcnet vmxnet3; do
  s=net-cable-$model
  port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
  python3 tests/net/slow.py "$port" &
  web=$!
  sleep 1
  # shellcheck disable=SC2046
  BOOT_WAIT=2 BOOT_EXTRA="-netdev user,id=n1 -device $model,netdev=n1,id=c1" boot build/arcane.img "$s" \
    pause1 $(keys "go get http://10.0.2.2:$port/ slow.txt") pause2 mon:set_link:c1:off pause2 $(keys "net") \
    mon:set_link:c1:on pause14 $(keys "net")
  kill "$web" 2>/dev/null
  # On its own line it is what `net` says; before, the log.
  if [ "$(grep -c ", no cable" "build/$s.serial")" = 2 ]; then echo "PASS [$s] the cable is seen out"
  else echo "FAIL [$s] the cable is not seen out"; ok=0; fi
  serial_has "$s" ", cable in"
  if [ "$(grep -c "^network: 10.0.2.15, gateway" "build/$s.serial")" = 2 ]; then echo "PASS [$s] DHCP twice"
  else echo "FAIL [$s] not DHCP twice"; ok=0; fi
  serial_has "$s" "200000 bytes saved in slow.txt"
  serial_has "$s" "address: 10.0.2.15"
done
# shellcheck disable=SC2046
BOOT_WAIT=2 BOOT_EXTRA="-netdev user,id=n1 -device e1000,netdev=n1,id=c1 -netdev user,id=n2,net=10.0.3.0/24 -device pcnet,netdev=n2,id=c2" \
  boot build/arcane.img net-two $(keys "net") mon:set_link:c1:off pause4 $(keys "net" "run ping 10.0.3.2") pause1 \
  mon:set_link:c1:on pause2 $(keys "net") mon:set_link:c2:off pause4 $(keys "net" "run ping 10.0.2.2")
serial_has net-two "network: e1000, 52:54:00:12:34:56"
serial_has net-two "also:    pcnet, 52:54:00:12:34:57, not used"
serial_has net-two "network: now pcnet"
serial_has net-two "also:    e1000, 52:54:00:12:34:56, no cable"
serial_has net-two "address: 10.0.3.15"
serial_has net-two "answer from 10.0.3.2 in "
serial_has net-two "also:    e1000, 52:54:00:12:34:56, not used"
serial_has net-two "network: now e1000"
serial_has net-two "also:    pcnet, 52:54:00:12:34:57, no cable"
serial_has net-two "answer from 10.0.2.2 in "
# A card that cannot tell its link gives way to one with a cable, and takes over from one without.
# shellcheck disable=SC2046
BOOT_WAIT=2 BOOT_EXTRA="-netdev user,id=n1 -device ne2k_pci,netdev=n1 -netdev user,id=n2,net=10.0.3.0/24 -device e1000,netdev=n2,id=c2" \
  boot build/arcane.img net-unsure $(keys "net" "run ping 10.0.3.2") mon:set_link:c2:off pause4 $(keys "net" "run ping 10.0.2.2")
serial_has net-unsure "also:    ne2000, 52:54:00:12:34:56, not used"
serial_has net-unsure "answer from 10.0.3.2 in "
serial_has net-unsure "network: now ne2000"
serial_has net-unsure "also:    e1000, 52:54:00:12:34:57, no cable"
serial_has net-unsure "answer from 10.0.2.2 in "
# A card whose I/O ports the firmware left off, as UEFI may: the monitor
# clears its PCI command register while the menu waits.
BOOT_WAIT=3 BOOT_EXTRA="-netdev user,id=n1 -device pcnet,netdev=n1,addr=0x10" BOOT_MENU="mon:o:/w:0xcf8:0x80008004 mon:o:/w:0xcfc:0 ret" boot build/arcane.img net-off
serial_has net-off "network: pcnet, 52:54:00:12:34:56"
serial_has net-off "network: 10.0.2.15, gateway 10.0.2.2"
if grep -q "jinxed panic" build/net-two.serial build/net-unsure.serial build/net-off.serial build/net-cable-*.serial; then echo "FAIL [net-cable] unexpected panic"; ok=0; fi

# big-jinxed: a jinxed of 10 MiB (feature big-jinxed: 8 MiB more, which it checks
# itself at boot) started by the BIOS arcane-boot, in text mode too, from an
# ISO on UEFI, installed, and put by an update on a disk whose EFI partition
# is of the older 16 MiB: the account and the user's file stay.
IMG=build/arcane-big.img JINXED_FEATURES=big-jinxed tools/build.sh >/dev/null || { echo "FAIL: big build"; exit 1; }
rm -rf build/big-root && cp -r build/root build/big-root
mkdir -p build/big-root/arcane/system/boot
cp build/jinxed.bin build/big-root/arcane/system/boot/jinxed.bin
cp build/esp/EFI/BOOT/BOOTX64.EFI build/big-root/arcane/system/boot/bootx64.efi
jfs/target/release/mkjfs build/big-disk.img build/big-root >/dev/null
python3 tools/make-iso.py build/big.iso build/esp/EFI/BOOT/BOOTX64.EFI build/jinxed.bin build/big-disk.img build/iso.bin build/mbr.bin
rm -rf build/big-root build/target-big.img && truncate -s 160M build/target-big.img
BOOT_VGA=std boot build/arcane-big.img big-jinxed until:ready
BOOT_MENU="down ret" boot build/arcane-big.img big-jinxed-text until:ready pause1 h e l p ret
big_disk() { echo "-drive format=raw,file=build/$1.img,if=ide,index=1"; }
password="a r c a n e minus t e s t"
# BOOT_EFI=other: UEFI, with the disks of BOOT_EXTRA alone.
# shellcheck disable=SC2046,SC2086
BOOT_TIMEOUT=240 BOOT_EFI=other BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="-cdrom build/big.iso $(big_disk target-big)" \
  boot build/arcane.img big-jinxed-install until:ready pause3 \
  tab right tab right right ret ret pause1 a r i tab $password tab $password ret \
  until:done
# shellcheck disable=SC2046
BOOT_TIMEOUT=240 BOOT_EFI=other BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$(big_disk target-big)" boot build/arcane.img big-jinxed-installed \
  until:ready pause3 $(keys "arcane-test") pause4 $(keys "write /arcane/home/p.txt kept" "rm /arcane/system/programs/paint.jx")
# The same jfs behind an EFI partition of 16 MiB with nothing in it.
python3 -c '
import struct
d = bytearray(open("build/target-big.img", "rb").read())
esp, jfs = struct.unpack_from("<I", d, 458)[0], struct.unpack_from("<I", d, 470)[0]
assert (esp, jfs) == (49152, 51200)
old = bytearray(len(d))
old[:512] = d[:512]
struct.pack_into("<I", old, 458, 32768)
struct.pack_into("<II", old, 470, 34816, len(d) // 512 - 34816)
old[34816 * 512:34816 * 512 + len(d) - jfs * 512] = d[jfs * 512:]
open("build/target-old.img", "wb").write(old)'
# shellcheck disable=SC2046
BOOT_TIMEOUT=240 BOOT_EFI=other BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="-cdrom build/big.iso $(big_disk target-old)" \
  boot build/arcane.img big-jinxed-update until:ready pause3 ret pause1 ret \
  until:done
# shellcheck disable=SC2046
BOOT_TIMEOUT=240 BOOT_EFI=other BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$(big_disk target-old)" boot build/arcane.img big-jinxed-updated \
  until:ready pause3 $(keys "arcane-test") pause4 $(keys "cat /arcane/home/p.txt" "ls /arcane/system/programs")
for s in big-jinxed big-jinxed-text big-jinxed-install big-jinxed-installed big-jinxed-update big-jinxed-updated; do
  serial_has $s "big-jinxed: 8 MiB as built"
  serial_has $s "jyu: ready"
  if grep -q "jinxed panic\|^panic:" build/$s.serial; then echo "FAIL [$s] unexpected panic"; ok=0; fi
done
serial_has big-jinxed "screen: 1280x800"
serial_has big-jinxed-text "kumi: text mode"
serial_has big-jinxed-text "jsh> help"
serial_has big-jinxed-install "installer: done"
serial_has big-jinxed-installed "files: on the disk"
serial_has big-jinxed-installed "login: ok"
serial_has big-jinxed-update "installer: arcane is on ata0"
serial_has big-jinxed-update "installer: update"
serial_has big-jinxed-update "installer: done"
serial_has big-jinxed-updated "files: on the disk"
serial_has big-jinxed-updated "login: ok"
serial_has big-jinxed-updated "kept"
serial_has big-jinxed-updated "paint.jx"
# That disk as jiro left it, every path under /jiro: refused by its name, and
# not a byte of it changes.
python3 -c '
import struct
d = bytearray(open("build/target-old.img", "rb").read())
jfs = struct.unpack_from("<I", d, 470)[0] * 512
table = int(d[jfs:jfs + 512].split(b"table 1 ")[1].split(b"\n")[0])
for at in range(jfs + 512, jfs + 512 * (1 + table), 512):
    s = bytes(d[at:at + 512]).rstrip(b"\0").replace(b" /arcane", b" /jiro")
    d[at:at + 512] = s.ljust(512, b"\0")
open("build/target-jiro.img", "wb").write(d)'
cp build/target-jiro.img build/target-jiro2.img
# shellcheck disable=SC2046
BOOT_TIMEOUT=240 BOOT_EFI=other BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="-cdrom build/big.iso $(big_disk target-jiro)" \
  boot build/arcane.img big-jinxed-jiro until:ready pause3 ret pause1 ret until:failed
serial_has big-jinxed-jiro "installer: failed: it was installed by jiro: arcane cannot update it"
if cmp build/target-jiro.img build/target-jiro2.img; then echo "PASS [big-jinxed-jiro] the disk did not change"
else echo "FAIL [big-jinxed-jiro] the disk changed"; ok=0; fi
# arcane-boot says why it does not start: no RAM where jinxed goes (BIOS), a
# jinxed linked for 1 MiB as before (UEFI).
BOOT_EXTRA="-m 72" boot build/arcane.img big-jinxed-ram
serial_has big-jinxed-ram "not enough memory: arcane needs 96 MiB"
screen_has big-jinxed-ram "not enough memory: arcane needs 96 MiB"
BOOT_EXTRA="-m 96" boot build/arcane.img big-jinxed-96
serial_has big-jinxed-96 "jyu: ready"
BOOT_EXTRA="-m 128" boot build/arcane-big.img big-jinxed-128
serial_has big-jinxed-128 "big-jinxed: 8 MiB as built"
rm -rf build/other-esp && mkdir -p build/other-esp/EFI/BOOT build/other-esp/ARCANE
cp build/esp/EFI/BOOT/BOOTX64.EFI build/other-esp/EFI/BOOT/
python3 -c '
d = bytearray(open("build/esp/ARCANE/JINXED.BIN", "rb").read())
assert d[2:16] == b"JINXED" + (0x4000000).to_bytes(8, "little")
d[8:16] = (0x100000).to_bytes(8, "little")
open("build/other-esp/ARCANE/JINXED.BIN", "wb").write(d)'
BOOT_EFI=other BOOT_VGA=std BOOT_EXTRA="-drive format=raw,file=fat:rw:build/other-esp" boot build/arcane.img big-jinxed-other
serial_has big-jinxed-other "JINXED.BIN is of another version than this arcane-boot"
rm -rf build/other-esp build/target-jiro.img build/target-jiro2.img
rm -f build/big.iso build/big-disk.img build/arcane-big.img build/target-big.img build/target-old.img

# ipv6: QEMU's user network has an IPv6 router (fec0::/64): an address, a
# ping. Then a Linux server on [::] (tests/linux/inet6.c) for arcane's own
# programs over ::1 and 127.0.0.1, and for the host (over IPv4, which QEMU
# passes on), TCP and UDP. ipv6-net: a whole network with IPv6 in a
# program (tests/net/six.py, as the host may have none): an address
# somebody has, names with one address or both, one that does not answer,
# a smaller link on the way, a machine that goes away without a word, calls
# from outside, and the cable taken out and put in. ipv6-only: the same
# without IPv4.
mkdir -p build/ipv6-root && rm -rf build/ipv6-root && cp -r build/root build/ipv6-root
musl-gcc -static-pie -O2 -o build/ipv6-root/arcane/home/inet6 tests/linux/inet6.c
rm -f build/ipv6-disk.img
jfs/target/release/mkjfs build/ipv6-disk.img build/ipv6-root >/dev/null
any_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
port=$(any_port)
rm -f build/ipv6-host.txt build/ipv6-udp.txt build/ipv6.serial
# (not before the server is there: arcane says nothing to a call too early,
# and QEMU would go on calling for a curl that has left)
( until grep -qs "serving on 8080" build/ipv6.serial; do sleep 1; done
  for _ in $(seq 90); do
    curl -s -m 3 --noproxy '*' "http://127.0.0.1:$port/" >> build/ipv6-host.txt && [ -s build/ipv6-host.txt ] && break
    sleep 1
  done ) &
host=$!
python3 -c '
import socket, sys, time
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.settimeout(1)
s.connect(("127.0.0.1", int(sys.argv[1])))
for _ in range(90):
    try:
        s.send(b"over udp")
        open("build/ipv6-udp.txt", "wb").write(s.recv(99))
        break
    except OSError: time.sleep(1)' "$port" &
host="$host $!"
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_DISK=build/ipv6-disk.img BOOT_EXTRA="-m 1G -nic user,model=e1000,hostfwd=tcp:127.0.0.1:$port-:8080,hostfwd=udp:127.0.0.1:$port-:8080" \
  boot build/arcane.img ipv6 pause2 $(keys "firewall allow 8080" "net" "run ping fec0::2") pause4 $(keys "run ping ::1") pause3 $(keys "run ping 2001:db8::1") pause4 \
  $(keys "run inet6 local") pause2 $(keys "go inet6 serve 8080 4") pause6 $(keys "run get http://[::1]:8080/" "run get http://localhost:8080/" \
  "run get http://127.0.0.1:8080/" "run get http://[::1]:8081/" "run get http://[::1/")
# shellcheck disable=SC2086
kill $host 2>/dev/null
serial_has ipv6 "ipv6:    fe80::"
serial_has ipv6 "ipv6:    fec0::"
serial_has ipv6 "gateway: fe80::2"
serial_has ipv6 "answer from fec0::2 in "
serial_has ipv6 "answer from ::1 in 0 ms"
serial_has ipv6 "inet6: local ok"
serial_has ipv6 "served by arcane to ::1"
serial_has ipv6 "served by arcane to ::ffff:127.0.0.1"
serial_has ipv6 "inet6: served"
serial_has ipv6 "get: connection refused"
if grep -q "served by arcane to ::ffff:10.0.2.2" build/ipv6-host.txt; then echo "PASS [ipv6] the host gets a page from arcane"
else echo "FAIL [ipv6] the host gets no page from arcane"; ok=0; fi
if grep -q "over udp" build/ipv6-udp.txt; then echo "PASS [ipv6] the host's datagram comes back"
else echo "FAIL [ipv6] the host's datagram does not come back"; ok=0; fi
if grep -q "jinxed panic\|not supported" build/ipv6.serial; then echo "FAIL [ipv6] a panic or a missing call"; ok=0; fi
# box_has NAME TEXT: tests/net/six.py saw TEXT
box_has() {
  if grep -qF -- "$2" "build/$1-box.txt"; then echo "PASS [$1] the network saw '$2'"
  else echo "FAIL [$1] the network did not see '$2'"; ok=0; fi
}
for kind in net only; do
  s=ipv6-$kind qport=$(any_port) bport=$(any_port)
  python3 tests/net/six.py "$qport" "$bport" "build/$s-box.txt" "$([ $kind = only ] && echo only6)" &
  box=$!
  more=("run get http://v4.test/" "run get http://refuses.test/")
  if [ $kind = net ]; then more+=("run get http://dead.test/" "run inet6 net"); fi
  # shellcheck disable=SC2046
  BOOT_WAIT=3 BOOT_TIMEOUT=150 BOOT_DISK=build/ipv6-disk.img \
    BOOT_EXTRA="-m 1G -device e1000,netdev=box -netdev dgram,id=box,local.type=inet,local.host=127.0.0.1,local.port=$qport,remote.type=inet,remote.host=127.0.0.1,remote.port=$bport" \
    boot build/arcane.img "$s" pause3 $(keys "firewall allow 8080" "net" "run ping v6.test") pause4 $(keys "run get http://both.test/" "run get http://v6.test/" \
    "run get http://[2001:db8:77::80]/big big.txt" "${more[@]}") pause12 \
    mon:set_link:box:off pause8 mon:set_link:box:on pause5 $(keys "run get http://v6.test/ after.txt") pause2
  kill "$box" 2>/dev/null
  serial_has "$s" "ipv6:    2001:db8:6:"
  serial_has "$s" "dns:     2001:db8:6::53"
  serial_has "$s" "answer from v6.test in "
  serial_has "$s" "300000 bytes saved in big.txt"
  serial_has "$s" "37 bytes saved in after.txt"
  for line in "dad: the first address is taken" "dad: another address is tried" "a router is asked for" "mld: groups are reported" "cable: a router is asked for at once" \
    "http over ipv6 / Host: both.test" "http over ipv6 / Host: v6.test" "http over ipv6 /big Host: [2001:db8:77::80]"; do
    box_has "$s" "$line"
  done
  if grep "BAD" "build/$s-box.txt"; then echo "FAIL [$s] wrong packets"; ok=0; fi
  if grep -q "jinxed panic\|not supported" "build/$s.serial"; then echo "FAIL [$s] a panic or a missing call"; ok=0; fi
done
for line in "http over ipv4 / Host: v4.test" "dead: a SYN with no answer" "http over ipv4 / Host: dead.test" "http over ipv4 / Host: refuses.test" "small: too big, said so" "gone: asked whether it is still there" "cable: dhcp is asked at once" \
  "called arcane over ipv6: served to 2001:db8:77::80" "called arcane over ipv4: served to ::ffff:203.0.113.80" \
  "arcane answers a datagram over ipv6: thanks" "arcane answers a datagram over ipv4: thanks"; do
  box_has ipv6-net "$line"
done
serial_has ipv6-net "inet6: net ok"
box_has ipv6-only "dns over ipv6"
serial_has ipv6-only "get: name not found"
serial_has ipv6-only "get: connection refused"

# firewall: what others may reach (IPv6, then IPv4). A server started on a
# port that is closed: tests/net/six.py calls and hears nothing, a toast
# asks, its button (in the list behind the bell) lets it in; a program cannot write the rules. firewall2,
# after a restart: the rule is kept; the host calls another port through
# QEMU and hears nothing until jsh lets it in; then the switch, and the
# settings' page (the switch, and the rule taken away).
mkdir -p build/firewall-root && rm -rf build/firewall-root && cp -r build/root build/firewall-root
musl-gcc -static-pie -O2 -o build/firewall-root/arcane/home/inet6 tests/linux/inet6.c
rm -f build/firewall-disk.img
jfs/target/release/mkjfs build/firewall-disk.img build/firewall-root >/dev/null
qport=$(any_port) bport=$(any_port)
python3 tests/net/six.py "$qport" "$bport" build/firewall-box.txt &
box=$!
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=4 BOOT_TIMEOUT=150 BOOT_DISK=build/firewall-disk.img \
  BOOT_EXTRA="-m 1G -device e1000,netdev=box -netdev dgram,id=box,local.type=inet,local.host=127.0.0.1,local.port=$qport,remote.type=inet,remote.host=127.0.0.1,remote.port=$bport" \
  boot build/arcane.img firewall pause4 $(keys "go inet6 net") until:port:8080:is:closed:to:others pause5 $(mouse 1159,781 click pause2 shot:fw-ask 995,418 click) pause8 shot:fw-in \
  $(keys "firewall" "run inet6 wall" "cat /arcane/system/firewall.txt") pause1
kill "$box" 2>/dev/null
serial_has firewall "firewall: port 8080 is closed to others: /arcane/home/inet6"
serial_has firewall "firewall: port 8080 open to /arcane/home/inet6"
serial_has firewall "inet6: net ok"
serial_has firewall "inet6: the wall stands"
serial_has firewall "allow 8080 /arcane/home/inet6"
if [ "$(grep -c "is closed to others" build/firewall.serial)" = 1 ]; then echo "PASS [firewall] the user is asked once"
else echo "FAIL [firewall] the user is not asked once"; ok=0; fi
for line in "not a word from arcane over ipv6" "called arcane over ipv6: served to 2001:db8:77::80" "called arcane over ipv4: served to ::ffff:203.0.113.80"; do
  box_has firewall "$line"
done
if grep "BAD\|reset by arcane" build/firewall-box.txt; then echo "FAIL [firewall] more than silence"; ok=0; fi
port=$(any_port)
python3 -c '
import socket, sys, time
at, page, echo = ("127.0.0.1", int(sys.argv[1])), False, False
log = open("build/firewall-host.txt", "w", buffering=1)
for _ in range(60):
    if not page:
        try: s = socket.create_connection(at, 2)
        except OSError: time.sleep(1); continue  # no QEMU yet
        s.settimeout(2)
        try:
            s.send(b"GET / HTTP/1.0\r\n\r\n")
            said = s.recv(200)
            page = b"served by arcane" in said
            let_in = "firewall: on, 2 let in" in open("build/firewall2.serial", errors="replace").read()
            print("tcp: a page" + (", once let in" if let_in else ", too early") if page else "tcp: refused", file=log)
        except TimeoutError: print("tcp: silence", file=log)
        except OSError: print("tcp: refused", file=log)
        s.close()
    if not echo:
        u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        u.settimeout(1)
        u.connect(at)
        try:
            u.send(b"knock")
            echo = u.recv(99) == b"knock"
            print("udp: an echo", file=log)
        except OSError: print("udp: silence", file=log)' "$port" &
host=$!
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=4 BOOT_DISK=build/firewall-disk.img BOOT_EXTRA="-m 1G -nic user,model=e1000,hostfwd=tcp:127.0.0.1:$port-:8081,hostfwd=udp:127.0.0.1:$port-:8081" \
  boot build/arcane.img firewall2 pause3 $(keys "firewall" "go inet6 serve 8081 30") pause9 $(keys "firewall" "firewall allow 8081") pause8 \
  $(keys "firewall close 8081" "firewall close 8081" "firewall off" "firewall on") \
  $(mouse 302,782 click pause1 250,569 click pause1 shot:fw-page 572,200 click pause1 shot:fw-off 572,200 click pause1 1010,274 click pause1 shot:fw-none)
kill "$host" 2>/dev/null
serial_has firewall2 "open:     port 8080, to /arcane/home/inet6"
serial_has firewall2 "closed:   port 8081, where /arcane/home/inet6 listens"
serial_has firewall2 "open:     port 8081, to any program"
serial_has firewall2 "port 8081 was not open"
serial_has firewall2 "firewall: off: others can reach every program that listens"
if tr -d '\r' <build/firewall2.serial | grep "^firewall: .* let in$" | tr '\n' ' ' |
  grep -qx "firewall: on, 2 let in firewall: on, 1 let in firewall: off, 1 let in firewall: on, 1 let in firewall: off, 1 let in firewall: on, 1 let in firewall: on, 0 let in "; then
  echo "PASS [firewall2] jsh and the settings change it"
else echo "FAIL [firewall2] jsh and the settings do not change it"; ok=0; fi
if [ "$(grep -c "^tcp: silence" build/firewall-host.txt)" -ge 2 ] && ! grep -q "tcp: refused" build/firewall-host.txt &&
  grep -q "tcp: a page, once let in" build/firewall-host.txt && grep -q "udp: silence" build/firewall-host.txt && grep -q "udp: an echo" build/firewall-host.txt; then
  echo "PASS [firewall2] the host hears nothing, then a page and an echo"
else echo "FAIL [firewall2] what the host hears"; sort build/firewall-host.txt | uniq -c; ok=0; fi
# On a text screen, a line, once for TCP and UDP.
# shellcheck disable=SC2046
BOOT_WAIT=4 BOOT_DISK=build/firewall-disk.img BOOT_EXTRA="-m 1G" boot build/arcane.img firewall-text $(keys "go inet6 serve 8082 1") pause3
serial_has firewall-text "the firewall keeps others from port 8082, where /arcane/home/inet6 listens: firewall allow 8082"
if [ "$(grep -c "is closed to others" build/firewall-text.serial)" = 1 ]; then echo "PASS [firewall-text] one question"
else echo "FAIL [firewall-text] not one question"; ok=0; fi
for f in firewall firewall2 firewall-text; do
  if grep -q "jinxed panic\|not supported" "build/$f.serial"; then echo "FAIL [$f] a panic or a missing call"; ok=0; fi
done
rm -rf build/firewall-root build/firewall-disk.img

# brightness: a laptop's panel by the machine's ACPI code (tests/acpi/screen.asl:
# every level set comes out of QEMU's debugcon), from the control centre, the
# settings and the brightness keys; kept across a start and a sleep. In both
# looks, and none of it on a PC without such a panel.
rm -rf build/brightness-root && cp -r build/root build/brightness-root
echo 30 > build/brightness-root/arcane/system/brightness.txt
rm -f build/brightness*.img build/brightness*.log build/brightness*.ppm
jfs/target/release/mkjfs build/brightness-disk.img build/brightness-root >/dev/null
rm build/brightness-root/arcane/system/appearance.txt
jfs/target/release/mkjfs build/brightness-glass.img build/brightness-root >/dev/null
panel="-acpitable file=jinxed/src/acpi/fixtures/screen.aml -debugcon file:build"
levels() { od -An -v -tu1 "build/$1.log" | xargs; }
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_TIMEOUT=200 BOOT_DISK=build/brightness-disk.img BOOT_EXTRA="$panel/brightness.log" boot build/arcane.img brightness \
  meta_l-a pause1 down shot:br-control right right pause1 shot:br-control2 esc $(mouse 302,782 click pause1 250,217 click pause1 shot:br-page 684,459 click pause1) shot:br-page2 \
  mon:o:/1b:0xb3:0x01 pause16 mon:o:/1b:0xb3:0x02 pause16 alt-tab pause1 $(keys "suspend") $(wake) until:awake:after pause4 $(keys "report") pause2
serial_has brightness "backlight: 11 levels by the machine's ACPI code, at 70%"
got=$(levels brightness)
if [ "$got" = "30 30 40 50 60 50 50" ]; then echo "PASS [brightness] the levels set: $got"
else echo "FAIL [brightness] the levels set: $got"; ok=0; fi
same_box br-page br-page2 554 440 260 40 not
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_DISK=build/brightness-disk.img BOOT_EXTRA="$panel/brightness2.log" boot build/arcane.img brightness2 $(keys "cat /arcane/system/brightness.txt")
if [ "$(levels brightness2)" = 50 ]; then echo "PASS [brightness2] as it was left"
else echo "FAIL [brightness2] the levels set: $(levels brightness2), expected 50"; ok=0; fi
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_DISK=build/brightness-glass.img BOOT_EXTRA="$panel/brightness3.log" boot build/arcane.img brightness-glass \
  meta_l-a pause1 down pause1 shot:br-glass right pause1 shot:br-glass2 esc $(keys "go settings") pause3 $(mouse 262,209 click pause1) shot:br-glass-page
same_box br-glass br-glass2 690 130 380 60 not
rm -rf build/brightness-root build/brightness-disk.img build/brightness-glass.img

# graphics-vmware: VMware's adapter, whose framebuffer UEFI set up: arcane
# leaves it as it is (the driver of Intel's says no word).
BOOT_EFI=fat BOOT_VGA=vmware BOOT_WAIT=2 boot build/arcane.img graphics-vmware until:jyu%:ready pause4 shot:vmware
serial_has graphics-vmware "screen: 1280x800"
colours_in vmware 970 0 310 760 232323 48b4dc c9b98f
if grep -q "left as the firmware set it" build/graphics-vmware.serial; then echo "FAIL [graphics-vmware] taken for Intel's"; ok=0
else echo "PASS [graphics-vmware] left alone"; fi

# battery: the machine's ACPI code, with a table more that has a battery,
# mains, a lid and a temperature (tests/acpi/qemu.asl): in jsh, in the
# taskbar, in the settings; what they say is changed from QEMU's monitor
# (mon:o:/1b, an I/O port). At 10 percent a box warns; the lid locks an arcane
# with a password. The power button asks, and turns off when pressed twice,
# or at once in text mode. Then none of it with a battery-less machine, and
# in safe mode.
rm -f build/battery*.ppm
fake="-acpitable file=jinxed/src/acpi/fixtures/qemu.aml"
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_TIMEOUT=150 BOOT_EXTRA="$fake" boot build/arcane.img battery $(keys "battery") shot:battery-mains \
  $(mouse 302,782 click pause1 290,473 click pause1 mon:o:/1b:0xb3:0x2a pause16 shot:battery-42 \
    mon:o:/1b:0xb3:0x0a pause16 shot:battery-low ret pause1 shot:battery-low-gone \
    1077,84 click pause1 $(keys "battery") \
    mon:system_powerdown pause2 shot:battery-box 776,440 click pause1 shot:battery-kept \
    mon:system_powerdown pause2 mon:system_powerdown pause4 shot:battery-on)
serial_has battery "power: ACPI, 2 tables"
serial_has battery "battery: 85%, charging, full in 45 min"
serial_has battery "JX-20: 4250 of 5000 mAh, 5200 when new, 11.9 V"
serial_has battery "mains:   plugged in"
serial_has battery "heat:    47 °C"
serial_has battery "lid:     open"
serial_has battery "power: battery low"
serial_has battery "battery: 10%, in use, 30 min left"
serial_has battery "mains:   not plugged in"
# Its icon, left of the clock: nearly full, then a sliver in the accent.
colours_in battery-mains 1093 770 83 24 ecdfd4
same_box battery-mains battery-42 1093 770 84 24 not
same_box battery-42 battery-low 1093 770 84 24 not
colours_in battery-low 1093 770 83 24 48b4dc
# The settings' page, with the time that is left.
same_box battery-42 battery-low-gone 420 406 500 60 not
# The boxes: the button chosen, gone after the answer.
pixel battery-low 726 425 a99ac4
pixel battery-box 590 425 a99ac4
pixel battery-kept 590 425 a99ac4 not
n=$(grep -c "^power: the button" build/battery.serial 2>/dev/null)
if [ "$n" = 3 ]; then echo "PASS [battery] the button, three times"
else echo "FAIL [battery] the button $n times, expected 3"; ok=0; fi
serial_has battery "power: off, by ACPI's methods"
off battery-on
BOOT_MENU="down ret" BOOT_VGA=std BOOT_EXTRA="$fake" boot build/arcane.img battery-text mon:o:/1b:0xb3:0x05 pause16 mon:system_powerdown pause4 shot:battery-text-on
serial_has battery-text "battery: 5% left, nearly empty"
serial_has battery-text "power: off, by ACPI's methods"
off battery-text-on
# shellcheck disable=SC2046
BOOT_VGA=std boot build/arcane.img battery-none $(keys "battery") shot:battery-none
serial_has battery-none "power: ACPI, 1 tables"
serial_has battery-none "battery: none"
pixel battery-none 1092 780 3a3050 not
pixel battery-none 1176 780 3a3050
# shellcheck disable=SC2046
BOOT_MENU="down down ret" BOOT_EXTRA="$fake" boot build/arcane.img battery-safe $(keys "battery")
serial_has battery-safe "battery: none"
if grep -q "^power: ACPI" build/battery-safe.serial; then echo "FAIL [battery-safe] the machine's code ran in safe mode"; ok=0; fi
# A method that never ends holds no one up: keys, clock and programs go on.
# shellcheck disable=SC2046
BOOT_EXTRA="-acpitable file=jinxed/src/acpi/fixtures/endless.aml" boot build/arcane.img battery-endless $(keys "battery" "run count")
serial_has battery-endless "battery: "
serial_has battery-endless "jsh> run count"
serial_has battery-endless "1 4 9 16 25"
# Closing the lid locks an arcane with an account (ari, password arcane-test);
# with the login over the desktop the button asks all the same.
rm -rf build/battery-root && cp -r build/root build/battery-root
python3 -c '
import hashlib, sys
salt = bytes(range(16))
h = hashlib.pbkdf2_hmac("sha256", b"arcane-test", salt, 200000).hex()
open(sys.argv[1], "w").write(f"arcane account 1\nname ari\nrounds 200000\nsalt {salt.hex()}\nhash {h}\n")' \
  build/battery-root/arcane/system/account.txt
printf 'lid lock\n' > build/battery-root/arcane/system/power.txt
rm -f build/battery-disk.img
jfs/target/release/mkjfs build/battery-disk.img build/battery-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_TIMEOUT=120 BOOT_DISK=build/battery-disk.img BOOT_EXTRA="$fake" boot build/arcane.img battery-lid $(keys "arcane-test") pause4 \
  "mon:o:/1b:0x70:0x51;o:/1b:0x71:1" pause16 shot:battery-lid-box $(keys "help") pause6 \
  mon:system_powerdown pause2 esc pause1 $(keys "arcane-test") pause4 $(keys "where") \
  "mon:o:/1b:0x70:0x51;o:/1b:0x71:0" pause16 mon:system_powerdown pause2 ret pause4 shot:battery-lid-on
serial_has battery-lid "power: lid closed"
serial_has battery-lid "login: locked"
pixel battery-lid-box 830 230 261c38
serial_has battery-lid "jsh> where"
serial_has battery-lid "power: lid open"
if grep -q "jsh> help" build/battery-lid.serial; then echo "FAIL [battery-lid] jsh ran a line behind the lock"; ok=0; fi
off battery-lid-on
if grep -q "jinxed panic" build/battery*.serial; then echo "FAIL [battery] unexpected panic"; ok=0; fi

# usb-audio: a USB sound card (QEMU's: class 1, full speed) plugged in while
# an AC'97 plays: the sound goes to it, its own volume is the volume, and the
# AC'97 is back once it is out. Then one that is the only card, on a hub.
rm -f build/usb-audio-usb.wav
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_SOUND=build/usb-audio.wav BOOT_EXTRA="-device qemu-xhci,id=xhci -audiodev wav,id=snd2,path=build/usb-audio-usb.wav" \
  boot build/arcane.img usb-audio $(keys "run beep 440 500") pause1 \
  mon:device_add:usb-audio,bus=xhci.0,port=1,audiodev=snd2,id=u1 pause3 $(keys "run beep 660 500") pause1 \
  $(keys "volume 20" "run beep 550 500") pause1 $(keys "volume 0" "run beep 990 500" "volume 80" "run beep 880 4000") pause1 \
  mon:device_del:u1 pause4 $(keys "run beep 300 500")
serial_has usb-audio "sound: AC'97, 48000 Hz"
serial_has usb-audio "sound: now USB audio"
serial_has usb-audio "sound: now AC'97"
for check in "usb-audio.wav 440:400-600 880:2000-4000 300:400-600" "usb-audio-usb.wav 660:400-600 550:400-600 880:300-2500"; do
  # shellcheck disable=SC2086
  if python3 tools/check-sound.py build/$check > build/usb-audio.check; then cat build/usb-audio.check
  else cat build/usb-audio.check; ok=0; fi
done
if python3 - <<'PY'
import sys, wave
import numpy as np
w = wave.open("build/usb-audio-usb.wav")
d = np.abs(np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16)[::2].astype(int))
loud = np.nonzero(d > 800)[0]
# The first two sounds: each starts after a silence.
a, b = loud[0], loud[np.nonzero(np.diff(loud) > 7000)[0][0] + 1]
one, two = d[a:a + 20000].max(), d[b:b + 20000].max()
print(f"at 80%: {one}, at 20%: {two}")
# QEMU's card goes in a straight line from -128 dB to +8: with -1.94 dB and
# -13.98 dB, a ratio of 1.106.
sys.exit(0 if 1.09 < one / two < 1.12 else 1)
PY
then echo "PASS [usb-audio] its own volume"; else echo "FAIL [usb-audio] its own volume"; ok=0; fi
rm -f build/usb-audio-usb.wav
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_EXTRA="-device qemu-xhci,id=xhci -device usb-hub,bus=xhci.0,port=1 -device usb-kbd,bus=xhci.0,port=1.1 -audiodev wav,id=snd2,path=build/usb-audio-usb.wav -device usb-audio,bus=xhci.0,port=1.2,audiodev=snd2" \
  boot build/arcane.img usb-audio-only $(keys "run beep 440 3000") pause2
serial_has usb-audio-only "sound: USB audio, 48000 Hz"
if python3 tools/check-sound.py build/usb-audio-usb.wav 440:2900-3100 > build/usb-audio.check; then cat build/usb-audio.check
else cat build/usb-audio.check; ok=0; fi
if grep -q "jinxed panic" build/usb-audio.serial build/usb-audio-only.serial; then echo "FAIL [usb-audio] unexpected panic"; ok=0; fi

# alsa: /dev/snd: a program that maps its ring, the volume, calls with
# nonsense, a sound that does not break while other programs never rest
# (tests/linux/snd.c, and for i386); then Alpine's own aplay and amixer
# (tools/alsa.lock): other rates and formats through alsa-lib, the card
# itself mapped, two at once.
tools/build-linux-tests.sh build/linux-tests >/dev/null
rm -rf build/alsa-root && cp -r build/root build/alsa-root
cp build/linux-tests/snd build/alsa-root/arcane/home/
if [ -f build/linux-tests/snd32 ]; then i386=1; cp build/linux-tests/snd32 build/alsa-root/arcane/home/
else i386=0; echo "SKIP [alsa] i386: no 32-bit libc (gcc-multilib)"; fi
python3 - build/alsa-root/arcane/home <<'PY'
import math, sys, wave
for name, hz, rate, channels, size in [("a", 523, 44100, 2, 2), ("b", 700, 48000, 2, 2), ("c", 900, 16000, 1, 3)]:
    w = wave.open(f"{sys.argv[1]}/{name}.wav", "wb")
    w.setparams((channels, size, rate, 0, "NONE", ""))
    top = 12000 << 8 * (size - 2)
    w.writeframes(b"".join(int(top * math.sin(2 * math.pi * hz * i / rate)).to_bytes(size, "little", signed=True) * channels for i in range(rate)))
PY
if python3 tools/linux-root.py tools/alsa.lock build/alsa-tools --flat >/dev/null 2>&1; then alsa=1; cp -r build/alsa-tools/. build/alsa-root/arcane/linux/
else alsa=0; echo "SKIP [alsa] aplay, arecord: no packages (offline?)"; fi
# Those of the later parts may listen (all are links to these).
printf 'firewall 1\nwall on\nallow 2 /arcane/linux/usr/bin/%s\nallow 2 /arcane/linux/usr/bin/%s\nallow 2 /arcane/linux/usr/bin/%s\n' aplay arecord alsaloop > build/alsa-root/arcane/system/camera.txt
jfs/target/release/mkjfs build/alsa.img build/alsa-root >/dev/null
bin=/arcane/linux/usr/bin
line=(); sounds="440:950-1050 440+660:950-1100 440:1950-2100"
if [ $alsa = 1 ]; then
  line=($(keys "run $bin/aplay -l" "run $bin/aplay a.wav") pause2 $(keys "run $bin/aplay c.wav") pause2 $(keys "run $bin/aplay -M -D hw:0 b.wav") pause2
    $(keys "run $bin/amixer sset Master 35%" "volume"))
  sounds+=" 523:950-1050 900:950-1050 700:950-1050"
fi
if [ $i386 = 1 ]; then
  line=($(keys "run ./snd32 two") pause2 "${line[@]}" $(keys "run ./snd32") pause8)
  sounds="${sounds/2100/2100 440+660:950-1100}"
fi
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_WAIT=3 BOOT_SOUND=build/alsa.wav BOOT_DISK=build/alsa.img boot build/arcane.img alsa $(keys "run ./snd play") pause2 $(keys "run ./snd two") pause2 $(keys "run ./snd busy") pause5 "${line[@]}" $(keys "run ./snd") pause6
for l in "snd: mapped ok" "snd: busy: late 0 times" "snd: volume ok" "snd: hostile ok"; do serial_has alsa "$l"; done
if [ $i386 = 1 ]; then
  if [ "$(grep -c "^snd: \(volume\|hostile\|mapped\) ok" build/alsa.serial)" = 9 ]; then echo "PASS [alsa] i386 too"
  else echo "FAIL [alsa] i386: some checks are missing"; ok=0; fi
fi
if [ $alsa = 1 ]; then
  for l in "card 0: arcane [AC'97], device 0: AC'97 [AC'97]" "Mono: Playback 35 [35%]" "volume: 35%"; do serial_has alsa "$l"; done
fi
# shellcheck disable=SC2086
if python3 tools/check-sound.py build/alsa.wav $sounds > build/alsa.check; then cat build/alsa.check
else cat build/alsa.check; ok=0; fi
if grep -q "jinxed panic\|snd: failed" build/alsa.serial; then echo "FAIL [alsa] a panic, or a check"; ok=0; fi

# microphone: a program is asked for before it hears, and refused where there
# is no bar; the bar says so as long as it hears, on the lock screen too, where
# it goes on but no other starts; the settings take the leave back, and what
# it hears ends.
tools/build-linux-tests.sh build/linux-tests >/dev/null
rm -rf build/mic-root && cp -r build/root build/mic-root
cp build/linux-tests/snd build/mic-root/arcane/home/
printf 'style classic\n' > build/mic-root/arcane/system/appearance.txt
python3 -c '
import hashlib
salt = bytes(16)
print(f"arcane account 1\nname ari\nrounds 1000\nsalt {salt.hex()}\nhash", hashlib.pbkdf2_hmac("sha256", b"pw", salt, 1000).hex())' > build/mic-root/arcane/system/account.txt
jfs/target/release/mkjfs build/mic.img build/mic-root >/dev/null
# shellcheck disable=SC2046
BOOT_TIMEOUT=200 BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/mic.img BOOT_EXTRA="-audiodev none,id=snd -device AC97,audiodev=snd" \
  boot build/arcane.img microphone pause3 $(keys "pw") pause4 $(mouse $(keys "run ./snd listen") until:asks:to:hear pause2 shot:microphone-ask 1120,733 click until:snd:listening pause2 shot:microphone-on \
  meta_l-l until:login:locked until:goes:on pause1 shot:microphone-locked $(keys "pw") until:may:again pause1 \
  302,782 click pause3 264,600 click pause2 shot:microphone-privacy 1020,222 click pause4 shot:microphone-off)
for l in "microphone: /arcane/home/snd asks to hear" "snd may hear" "snd hears" "snd: another one may not" "snd: the first goes on" "snd: another one may again"; do serial_has microphone "$l"; done
count microphone -eq "$(grep -ac "asks to hear" build/microphone.serial)" 2 "questions, the second once the leave was taken back"
count microphone -ge "$(grep -ac "snd: a break" build/microphone.serial)" 1 "breaks (it may fall behind too)"
for s in on locked; do colours_in microphone-$s 1000 768 104 28 ff4d4d; done
if same_box microphone-on microphone-off 1000 768 104 28 not | grep -q PASS; then echo "PASS [microphone] the sign goes"; else echo "FAIL [microphone] the sign stays"; ok=0; fi
# Allowed already, but whoever logs in to a text session sees no sign: it ends.
# Another file there has no leave.
printf 'firewall 1\nwall on\nallow 2 /arcane/home/snd\n' > build/mic-root/arcane/system/camera.txt
jfs/target/release/mkjfs build/mic.img build/mic-root >/dev/null
# shellcheck disable=SC2046
BOOT_TIMEOUT=200 BOOT_VGA=std BOOT_WAIT=3 BOOT_DISK=build/mic.img BOOT_EXTRA="-audiodev none,id=snd -device AC97,audiodev=snd" \
  boot build/arcane.img microphone-session pause3 $(keys "pw") pause4 $(mouse $(keys "run ./snd listen") until:snd:listening pause1 \
  meta_l-l until:goes:on 922,521 click $(keys "pw") until:text:session pause3 $(keys "rm snd") pause2)
for l in "snd: failed: the first one hears (errno 13)" "camera: /arcane/home/snd changed"; do serial_has microphone-session "$l"; done
rm build/mic-root/arcane/system/{account,camera}.txt
jfs/target/release/mkjfs build/mic.img build/mic-root >/dev/null
# shellcheck disable=SC2046
BOOT_DISK=build/mic.img BOOT_EXTRA="-audiodev none,id=snd -device AC97,audiodev=snd" boot build/arcane.img microphone-text $(keys "run ./snd listen") pause3 $(keys "echo still here") pause1
serial_has microphone-text "snd: failed: two more hear (errno 13)"
for n in microphone microphone-session microphone-text; do serial_lacks $n "jinxed panic"; done
rm -rf build/mic-root build/mic.img

# record: the microphone of an AC'97, then the line input and the microphone
# of an HD Audio card, hear 600 Hz: arecord writes it (through alsa-lib, at
# 8 kHz too, and mapped), and aplay plays it on a USB card.
if [ -x build/alsa-tools/usr/bin/arecord ] && command -v pulseaudio >/dev/null; then
  bin=/arcane/linux/usr/bin
  tools/make-pulse.sh "$PWD/build/pulse" 600 2>/dev/null & pulse=$!
  for _ in $(seq 100); do pactl -s "unix:$PWD/build/pulse/pulse" list short sinks 2>/dev/null | grep -qw out && break; sleep 0.1; done
  pa=server=unix:$PWD/build/pulse/pulse,in.name=tone.monitor,out.name=out,in.latency=10000,out.latency=10000
  for card in "ac97 -device AC97," "line -device intel-hda -device hda-duplex," "micro -device intel-hda -device hda-micro,"; do
    n=record-${card%% *}
    rm -f "build/$n.wav"; cp build/alsa.img build/record.img
    # shellcheck disable=SC2046
    BOOT_TIMEOUT=150 BOOT_WAIT=2 BOOT_VGA=std BOOT_DISK=build/record.img BOOT_EXTRA="-audiodev pa,id=pa,$pa ${card#* }audiodev=pa -device qemu-xhci,id=xhci -audiodev wav,id=snd2,path=build/$n.wav -device usb-audio,bus=xhci.0,audiodev=snd2" \
      boot build/arcane.img "$n" $(keys "run $bin/arecord -d 2 -f S16_LE -r 48000 -c 2 1.wav") pause3 $(keys "run $bin/arecord -d 1 -f S16_LE 2.wav") pause2 \
      $(keys "run $bin/arecord -M -D hw:0 -f S16_LE -r 48000 -c 2 -d 1 3.wav") pause2 $(keys "run $bin/aplay 1.wav 2.wav") pause4 $(keys "run $bin/aplay 3.wav") pause1
    if python3 tools/check-sound.py "build/$n.wav" 600:2900-3300 600:950-1050 > build/record.check; then sed "s/\[sound\]/[$n]/" build/record.check
    else sed "s/\[sound\]/[$n]/" build/record.check; ok=0; fi
    if grep -q "jinxed panic" "build/$n.serial"; then echo "FAIL [$n] unexpected panic"; ok=0; fi
  done
  kill $pulse; wait $pulse 2>/dev/null; rm -rf build/pulse build/record.img
else echo "SKIP [record] needs aplay (the part alsa) and pulseaudio on the host"; fi

# headset: tests/usb/headset.py plugs headsets in that QEMU has not: audio
# class 1 at 44 100 Hz and 24 bits, class 2 at high speed and 32 bits, both
# with clocks of their own (feedback), a volume in dB and a microphone. Each
# is pulled out while a program records from it: it hears silence, and ends
# as it would have.
if [ -x build/alsa-tools/usr/bin/arecord ]; then
  bin=/arcane/linux/usr/bin
  for kind in one two; do
    n=headset-$kind; rm -f build/headset.sock
    cp build/alsa.img build/headset.img
    PYTHONUNBUFFERED=1 python3 tests/usb/headset.py $kind build/headset.sock "build/$n.wav" > "build/$n.log" & headset=$!
    # shellcheck disable=SC2046
    BOOT_WAIT=3 BOOT_VGA=std BOOT_DISK=build/headset.img BOOT_EXTRA="-device qemu-xhci,id=xhci -chardev socket,id=c,path=build/headset.sock,server=on,wait=off -device usb-redir,bus=xhci.0,chardev=c,id=hs" \
      boot build/arcane.img "$n" pause1 $(keys "run $bin/aplay b.wav") pause2 $(keys "run $bin/arecord -d 2 -f S16_LE -r 48000 -c 2 1.wav") pause3 \
      $(keys "volume 50" "run $bin/aplay 1.wav") pause3 $(keys "run $bin/arecord -d 4 -f S16_LE -r 48000 -c 2 2.wav") pause1 mon:device_del:hs pause5 $(keys "where")
    wait $headset
    serial_has "$n" "sound: now USB audio"
    serial_has "$n" "sound: now none"
    for l in "volume -1.94 dB" "volume -6.02 dB" "interface 2 setting 1" "interface 2 setting 0" "$([ $kind = one ] && echo "rate 44100" || echo "rate 48000")"; do
      if grep -qF -- "$l" "build/$n.log"; then echo "PASS [$n] the headset was told '$l'"; else echo "FAIL [$n] the headset was not told '$l'"; ok=0; fi
    done
    # As many frames as its clock takes: 43.95 a ms, 6.0125 in 125 us.
    if grep -qE "^fed $([ $kind = one ] && echo '43\.9[45]' || echo '6\.01')[0-9]* frames a packet, [0-9]+ packets, 0 odd" "build/$n.log"; then
      echo "PASS [$n] $(tail -1 "build/$n.log")"; else echo "FAIL [$n] $(tail -1 "build/$n.log")"; ok=0; fi
    if python3 tools/check-sound.py "build/$n.wav" 700:950-1050 "$([ $kind = one ] && echo 500 || echo 700):1900-2100" > build/headset.check; then sed "s/\[sound\]/[$n]/" build/headset.check
    else sed "s/\[sound\]/[$n]/" build/headset.check; ok=0; fi
    if grep -q "jinxed panic" "build/$n.serial"; then echo "FAIL [$n] unexpected panic"; ok=0; fi
    if [ "$(tail -c 200 "build/$n.serial" | grep -c "/arcane/home")" -ge 1 ]; then echo "PASS [$n] jsh goes on after the headset is out"
    else echo "FAIL [$n] jsh did not come back after the headset is out"; ok=0; fi
  done
  # A webcam's microphone comes first, which refuses to be started once, with
  # a keyboard in it: both work, and a sound card plugged in after it plays, at
  # once each of the six times; then a newer one does, until it is out.
  n=headset-mic; rm -f build/headset.sock build/$n-a.wav build/$n-b.wav
  cp build/alsa.img build/headset.img
  PYTHONUNBUFFERED=1 python3 tests/usb/headset.py mic build/headset.sock build/headset-mic.wav > build/$n.log & headset=$!
  again=(); for _ in 1 2 3 4 5; do again+=(mon:device_add:usb-audio,bus=xhci.0,port=2,audiodev=snd2,id=u1 pause2 mon:device_del:u1 pause1); done
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=150 BOOT_WAIT=3 BOOT_VGA=std BOOT_DISK=build/headset.img BOOT_EXTRA="-device qemu-xhci,id=xhci -chardev socket,id=c,path=build/headset.sock,server=on,wait=off -audiodev wav,id=snd2,path=build/$n-a.wav -audiodev wav,id=snd3,path=build/$n-b.wav" \
    boot build/arcane.img "$n" mon:device_add:usb-redir,bus=xhci.0,port=1,chardev=c,id=hs pause4 "${again[@]}" \
    mon:device_add:usb-audio,bus=xhci.0,port=2,audiodev=snd2,id=u1 pause2 $(keys "run $bin/aplay b.wav") pause2 $(keys "run $bin/arecord -d 2 -f S16_LE -r 48000 -c 2 1.wav") pause3 $(keys "run $bin/aplay 1.wav") pause3 \
    mon:device_add:usb-audio,bus=xhci.0,port=3,audiodev=snd3,id=u2 pause2 $(keys "run beep 880 500") pause1 mon:device_del:u2 pause2 $(keys "run beep 300 500") pause1
  kill $headset 2>/dev/null; wait $headset 2>/dev/null
  serial_has "$n" ": 1 keyboards, 0 mice, 0 hubs"
  if [ "$(grep -c "sound: now USB audio" build/$n.serial)" = 6 ]; then echo "PASS [$n] a card plugged in six times plays each time"
  else echo "FAIL [$n] a card plugged in six times did not play each time"; ok=0; fi
  serial_has "$n" "volume: 35%"
  if grep -qx refused build/$n.log; then echo "PASS [$n] its microphone was started again"; else echo "FAIL [$n] its microphone was not refused"; ok=0; fi
  for check in "a.wav 700:950-1050 500:1900-2100 300:400-600" "b.wav 880:400-600"; do
    # shellcheck disable=SC2086
    if python3 tools/check-sound.py build/$n-$check > build/headset.check; then sed "s/\[sound\]/[$n]/" build/headset.check
    else sed "s/\[sound\]/[$n]/" build/headset.check; ok=0; fi
  done
  if grep -q "jinxed panic" build/$n.serial; then echo "FAIL [$n] unexpected panic"; ok=0; fi
  rm -f build/headset.sock build/headset.img build/$n-?.wav
else echo "SKIP [headset] needs aplay (the part alsa)"; fi

# camera: tests/usb/webcam.py plugs webcams in that QEMU has not, over
# isochronous (with a microphone in it) and bulk transfers, in the classic
# look and in glass: the user is asked, the picture is there and moves, the
# bar says so, a photo is saved; a Linux program as <linux/videodev2.h> has
# it, raw and JPEG; taken out while it is on; the settings take the leave back.
# camera-lock: off while the screen is locked, and on after. camera-text: no
# bar, no camera. camera-hostile: one bad camera after the other, then a good.
if python3 -c "import PIL" 2>/dev/null; then
  rm -rf build/camera-root && cp -r build/root build/camera-root
  gcc -static -O2 -Wall -o build/camera-root/arcane/home/video tests/linux/glibc/video.c
  usb="-m 1G -device qemu-xhci,id=xhci -chardev socket,id=c,path=build/camera.sock,server=on,wait=off -device usb-redir,bus=xhci.0,chardev=c,id=cam"
  camera_boot() { # NAME KIND STEPS...
    local n=$1 kind=$2; shift 2
    rm -f build/camera.sock build/camera.img
    jfs/target/release/mkjfs build/camera.img build/camera-root >/dev/null
    PYTHONUNBUFFERED=1 python3 tests/usb/webcam.py "$kind" build/camera.sock > "build/$n.log" & webcam=$!
    BOOT_TIMEOUT=${BOOT_TIMEOUT:-280} BOOT_VGA=${BOOT_VGA:-std} BOOT_WAIT=3 BOOT_DISK=build/camera.img BOOT_EXTRA="$usb" boot build/arcane.img "$n" pause3 "$@"
    kill $webcam 2>/dev/null; wait $webcam 2>/dev/null
    if grep "BAD\|Traceback" "build/$n.log"; then echo "FAIL [$n] the camera was asked nonsense"; ok=0; fi
    serial_lacks "$n" "jinxed panic"
  }
  for kind in iso bulk; do
    n=camera-$kind
    if [ $kind = iso ]; then allow=1120,733 bar="1000 768 104 28"; else allow=1120,118 bar="940 2 110 24"; rm -f build/camera-root/arcane/system/appearance.txt; fi
    # shellcheck disable=SC2046
    camera_boot $n $kind $(mouse $(keys "run camera") until:camera.jx:asks pause2 shot:$n-ask $allow click until:camera:on pause4 shot:$n-live1 pause1 shot:$n-live2 spc pause4 shot:$n-photo \
      esc pause4 shot:$n-off $(keys "ls pictures" "run video") until:video:asks pause3 click until:video:ok pause2 \
      $(keys "go settings") pause3 264,600 click pause2 shot:$n-privacy alt-tab pause1 $(keys "cat /arcane/system/camera.txt" "run camera") pause3 mon:device_del:cam pause4 shot:$n-out esc pause1 $(keys "where"))
    for l in "camera.jx asks to see" "camera.jx may see" "camera: on, 640x480 MJPG" "video: MJPG Motion-JPEG 640x480 1/30 1/15" "home/video may see" "camera: on, 320x240" \
      "video: 10 of 10 raw pictures are right" "video: ok" ".png" "allow 1 /arcane/home/video"; do serial_has $n "$l"; done
    if [ "$(grep -c "camera: on" build/$n.serial)" = "$(grep -c "camera: off" build/$n.serial)" ]; then echo "PASS [$n] off each time"; else echo "FAIL [$n] not off each time"; ok=0; fi
    if grep -q "format 1 frame 1 time 333333" build/$n.log && ! grep -q "commit format [^12]" build/$n.log; then echo "PASS [$n] both formats were agreed on"; else echo "FAIL [$n] what was agreed on"; ok=0; fi
    # Two of the bars that stay in their place.
    pixel_near $n-live1 680 400 ff00ff
    pixel_near $n-live1 800 400 ff0000
    same_box $n-live1 $n-live2 340 200 600 100 not
    # shellcheck disable=SC2086
    colours_in $n-live1 $bar ff4d4d
    # shellcheck disable=SC2086
    if ! same_box $n-live1 $n-out $bar not | grep -q PASS; then echo "FAIL [$n] the sign stays"; ok=0; else echo "PASS [$n] the sign goes"; fi
    if [ "$(tail -c 300 "build/$n.serial" | grep -c "/arcane/home")" -ge 1 ]; then echo "PASS [$n] jsh goes on"; else echo "FAIL [$n] jsh does not go on"; ok=0; fi
  done
  # Allowed already, with an account to lock for. The last lines of the log
  # are of the locked time.
  printf 'firewall 1\nwall on\nallow 1 /arcane/system/programs/camera.jx\n' > build/camera-root/arcane/system/camera.txt
  printf 'style classic\n' > build/camera-root/arcane/system/appearance.txt
  python3 -c '
import hashlib
salt = bytes(16)
print(f"arcane account 1\nname ari\nrounds 1000\nsalt {salt.hex()}\nhash", hashlib.pbkdf2_hmac("sha256", b"pw", salt, 1000).hex())' > build/camera-root/arcane/system/account.txt
  n=camera-lock
  # shellcheck disable=SC2046
  camera_boot $n bulk $(keys "pw") pause4 $(keys "run camera") until:camera:on pause3 shot:$n-1 meta_l-l until:login:locked pause4 shot:$n-2 $(keys "pw") pause5 shot:$n-3 esc pause1
  if [ "$(grep -ao "camera: on\|camera: off\|login: locked" build/$n.serial | tr -d '\n')" = "camera: onlogin: lockedcamera: offcamera: oncamera: off" ]; then echo "PASS [$n] off while locked, then on"
  else echo "FAIL [$n] not off while locked, or not on after"; ok=0; fi
  rm build/camera-root/arcane/system/account.txt
  n=camera-text
  # shellcheck disable=SC2046
  BOOT_VGA=cirrus camera_boot $n iso $(keys "run video refused") pause3
  serial_has $n "video: refused"
  serial_lacks $n "camera: on"
  n=camera-hostile
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=240 BOOT_UNTIL=150 camera_boot $n hostile $(keys "run camera") pause5 shot:$n-1 pause100 shot:$n-2 esc pause2 $(keys "where")
  if [ "$(grep -c "^now " build/$n.log)" = 14 ]; then echo "PASS [$n] all fourteen were there"; else echo "FAIL [$n] not all were there"; ok=0; fi
  pixel_near $n-2 680 400 ff00ff
  if [ "$(tail -c 300 "build/$n.serial" | grep -c "/arcane/home")" -ge 1 ]; then echo "PASS [$n] jsh goes on"; else echo "FAIL [$n] jsh does not go on"; ok=0; fi
  rm -rf build/camera-root build/camera.img build/camera.sock
fi

# procfs: /proc, /sys and /dev: our test (tests/linux/proc.c), then programs
# that read them, unmodified, from Alpine (tools/make-procps.sh): ps, top,
# free, uptime, lsof... of procps-ng, and busybox's own.
tools/build-linux-tests.sh build/linux-tests >/dev/null
rm -rf build/procfs-root && cp -r build/root build/procfs-root
mkdir -p build/procfs-root/arcane/home/linux && cp build/linux-tests/proc build/procfs-root/arcane/home/linux/
[ -d build/procps/root ] || tools/make-procps.sh >/dev/null 2>&1 || rm -rf build/procps/root
[ ! -d build/procps/root ] || cp -r build/procps/root/. build/procfs-root/arcane/linux/
jfs/target/release/mkjfs build/procfs.img build/procfs-root >/dev/null
# shellcheck disable=SC2046
BOOT_WAIT=5 BOOT_DISK=build/procfs.img boot build/arcane.img procfs $(keys "cd linux" "run proc x") pause8 $(keys "tasks")
serial_has procfs "proc: by /dev/stdout"
serial_has procfs "proc: ok"
serial_has procfs "proc: run again by /proc/self/exe"
serial_has procfs "proc: run again by an open file"
if grep -q "jinxed panic\|not supported" build/procfs.serial; then echo "FAIL [procfs] a panic, or a missing call"; ok=0; fi
if [ -d build/procps/root ]; then
  # sleep, the first program, is what the others look at.
  b=/arcane/linux/bin u=/arcane/linux/usr/bin
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=240 BOOT_WAIT=3 BOOT_DISK=build/procfs.img boot build/arcane.img procps $(keys "go $b/busybox sleep 1000") pause2 \
    $(keys "run $b/ps aux") pause3 $(keys "run $b/ps -eo pid,ppid,stat,comm,args") pause3 $(keys "run $u/top -b -n 1") pause4 \
    $(keys "run $u/free -k") pause2 $(keys "run $u/uptime") pause2 $(keys "run $u/pgrep -a busybox") pause2 $(keys "run $u/pmap 2") pause2 \
    $(keys "run $u/lsof -n -p 2") pause6 $(keys "run /arcane/linux/sbin/sysctl kernel.osrelease") pause2 \
    $(keys "run $b/busybox ps") pause2 $(keys "run $b/busybox top -b -n 1") pause2 $(keys "run $b/busybox lsof") pause2 \
    $(keys "run $b/busybox netstat -anu") pause2 $(keys "run $b/busybox route -n") pause2 $(keys "run $b/busybox pstree -p") pause2 \
    $(keys "run $b/busybox df / /proc") pause2 $(keys "run $b/busybox cp /etc/passwd /tmp/moved" "run $b/busybox mv /tmp/moved /dev/shm/" "run $b/busybox df /dev/shm") pause2 $(keys "run $b/busybox ls -l /dev/shm") pause2 $(keys "run $b/busybox ls -l /proc/2") pause2 \
    $(keys "run $b/busybox dd if=/dev/zero of=/dev/full count=1") pause2
  # A line that REGEX is all of, and what it shows.
  while IFS='~' read -r what line; do
    if grep -qxE -- "$line" build/procps.serial 2>/dev/null; then echo "PASS [procps] $what"
    else echo "FAIL [procps] $what: no line '$line'"; ok=0; fi
  done <<'EOF'
ps lists what sleeps~arcane +2 +[0-9.]+ +[0-9.]+ +[0-9]{4,} +[0-9]{3,} console +Ss +[0-9:]+ +0:00 busybox sleep.*
ps lists itself, running~arcane +[0-9]+ .* Rs\+ +[0-9:]+ +0:00 ps aux
ps reads whole command lines~ +2 +1 Ss +busybox +busybox sleep 1000
top counts tasks~Tasks: 3 total, 1 running, 2 sleep.*
top shares out the CPU~%Cpu\(s\): +[0-9.]+ us, +[0-9.]+ sy, .* +[1-9][0-9.]* id, .*
top lists itself~ +[0-9]+ arcane +20 +0 +[0-9]+ +[0-9]+ +0 R .* top *
free counts memory~Mem: +1[12][0-9]{4} +[0-9]{5} +[0-9]{5} +0 +0 +[0-9]{5}
uptime~ [0-9:]+ up [0-9]+ min, .*load average: 0\.[0-9]+, 0\.[0-9]+, 0\.[0-9]+
pgrep finds by name~2 busybox sleep 1000
pmap shows its libraries~0000[0-9a-f]+ +[0-9]+K r-x-- ld-musl-x86_64\.so\.1
lsof names its program~busybox +2 arcane +txt +REG +0,1 +[0-9]+ +[0-9]+ /bin/busybox
lsof names what is mapped~busybox +2 arcane +mem +REG +0,1 +[0-9]+ +[0-9]+ /lib/ld-musl-x86_64\.so\.1
lsof names what is open~busybox +2 arcane +0u +CHR +5,1 .* /dev/console
sysctl~kernel\.osrelease = 6\.1\.0-arcane
busybox ps~ +2 arcane +0:00 busybox sleep 1000
busybox top~ +2 +1 arcane +S +[0-9]+ +1% +0 +0% busybox sleep 1000
busybox lsof~2	/bin/busybox	0	/dev/console
busybox netstat~Proto Recv-Q Send-Q .*
busybox route~0\.0\.0\.0 +10\.0\.2\.2 +0\.0\.0\.0 +UG .* eth0
busybox pstree, from jsh~jsh\(1\)-\+-busybox\(2\)
busybox df, the disk as it is~jfs +[0-9]{4,5} .* /
busybox mv moves a file to /dev/shm~-rw.* moved
busybox df, the room of /dev/shm~shm +[0-9]{5,} .* /dev/shm
busybox ls follows links~lrwx.* exe -> /bin/busybox
/dev/full~dd: error writing '/dev/full': No space left on device
EOF
  if grep -q "jinxed panic" build/procps.serial; then echo "FAIL [procps] unexpected panic"; ok=0; fi
else
  echo "SKIP [procps] no build/procps/root (tools/make-procps.sh needs the network)"
fi

# programs-linux: the programs of everyday (python, git, gcc, make, node,
# perl, sqlite, tar, rsync, coreutils...), as Alpine Linux builds them
# (tools/programs.lock, fetched once), at work: tests/linux/programs.
if [ ! -d build/programs/root ]; then
  python3 tools/linux-root.py tools/programs.lock build/programs/new >/dev/null 2>&1 && mv build/programs/new build/programs/root
fi
if [ -d build/programs/root ]; then
  rm -rf build/programs-root && cp -r build/root build/programs-root
  cp -alf build/programs/root/. build/programs-root/arcane/linux/
  ln -sf bash build/programs-root/arcane/linux/bin/sh
  cp -r tests/linux/programs build/programs-root/arcane/home/
  jfs/target/release/mkjfs --links --free 300 build/programs.img build/programs-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=2500 BOOT_UNTIL=2400 BOOT_EXTRA="-m 2G" BOOT_WAIT=3 BOOT_DISK=build/programs.img boot build/arcane.img programs-linux \
    $(keys "run /arcane/linux/bin/bash programs/run.sh") until:all-done pause3 $(keys "tasks")
  rm -rf build/programs.img build/programs-root
  for t in $(sed -n 's/^t \([a-z]*\) .*/\1/p' tests/linux/programs/run.sh); do serial_has programs-linux "ok: $t"; done
  if grep -qF "not supported" build/programs-linux.serial; then echo "FAIL [programs-linux] a call is missing"; ok=0
  else echo "PASS [programs-linux] no missing call"; fi
  n=$(sed -n '/^jsh> tasks/,/^jsh> /p' build/programs-linux.serial | grep -cE "^ +[0-9]+  [a-z]+ +[a-z]+$")
  if [ "$n" = 1 ]; then echo "PASS [programs-linux] no task left behind"
  else echo "FAIL [programs-linux] tasks listed $n lines, expected 1 (jsh)"; ok=0; fi
  if grep -q "jinxed panic" build/programs-linux.serial 2>/dev/null; then echo "FAIL [programs-linux] unexpected panic"; ok=0; fi
else
  echo "SKIP [programs-linux] the packages of tools/programs.lock could not be fetched"
fi

# linux-tools: strace, gdb, tmux, vim, a web server, sshd, PostgreSQL and
# Python's own tests, as Alpine Linux builds them (tools/tools.lock, fetched
# once), at work: tests/linux/tools. TOOLS="NAME...": only those.
if [ ! -d build/tools/root ]; then
  mkdir -p build/tools && python3 tools/linux-root.py tools/tools.lock build/tools/new >/dev/null 2>&1 && mv build/tools/new build/tools/root
fi
if [ -d build/tools/root ]; then
  rm -rf build/tools-root && cp -r build/root build/tools-root
  cp -alf build/tools/root/. build/tools-root/arcane/linux/
  ln -sf bash build/tools-root/arcane/linux/bin/sh
  cp -r tests/linux/tools build/tools-root/arcane/home/
  jfs/target/release/mkjfs --links --free 300 build/tools.img build/tools-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=3000 BOOT_UNTIL=2900 BOOT_EXTRA="-m 2G" BOOT_WAIT=3 BOOT_DISK=build/tools.img boot build/arcane.img linux-tools \
    $(keys "run /arcane/linux/bin/bash tools/run.sh ${TOOLS:-}") until:all-done pause3 $(keys "tasks")
  rm -rf build/tools.img build/tools-root
  for t in ${TOOLS:-$(sed -n 's/^t \([a-z]*\) .*/\1/p; s/^for m in \(.*\); do/\1/p' tests/linux/tools/run.sh | sed '/ /s/[a-z][a-z]*/python-&/g')}; do serial_has linux-tools "ok: $t"; done
  if grep -q "jinxed panic" build/linux-tools.serial 2>/dev/null; then echo "FAIL [linux-tools] panic"; ok=0; fi
else
  echo "SKIP [linux-tools] the packages of tools/tools.lock could not be fetched"
fi

# virtio-blk, virtio-scsi: arcane's files on the disks of virtual machines,
# through the modern registers and the legacy ports. A file is written in
# one boot, and is the same in the next and on the disk itself; then the
# disk is taken away (every command fails) and arcane goes on without it.
disk_kind() {
  local name=$1 on=$2 opts=$3 errors=${4:-2} boots=("" "-again" "-gone")
  cp build/arcane-disk.img "build/disk-$name.img"
  # The size of a card is a power of 2, for QEMU.
  case $name in sd*) truncate -s 64M "build/disk-$name.img" ;; esac
  # The metadata of an NVMe disk's blocks comes after them all in its image;
  # all ones is what is not checked.
  case $name in nvme-meta*) head -c $(($(stat -c %s build/arcane-disk.img) / 64 + (1 << 20))) /dev/zero | tr '\0' '\377' >> "build/disk-$name.img" ;; esac
  opts="-drive if=none,id=dk,format=raw,file=build/disk-$name.img $opts"
  # shellcheck disable=SC2046
  BOOT_DISK=none BOOT_WAIT=3 BOOT_EXTRA="$opts" boot build/arcane.img "disk-$name" \
    $(keys "cat /arcane/system/source/jlc.jl > /arcane/home/k.jl" "write /arcane/home/k.txt kept on $name") pause3
  # shellcheck disable=SC2046
  BOOT_DISK=none BOOT_WAIT=3 BOOT_EXTRA="$opts" boot build/arcane.img "disk-$name-again" \
    $(keys "cat /arcane/home/k.txt" "run same /arcane/home/k.jl /arcane/system/source/jlc.jl" "disk" "smart") pause2
  # The first sector of pair.jl cannot be read; then no sector can.
  python3 -c 'import sys; d, f = (open(p, "rb").read() for p in sys.argv[1:]); print(f"""[inject-error]
event = "read_aio"
sector = "{d.index(f) // 512}"
errno = "5"
once = "off" """)' "build/disk-$name.img" programs/pair.jl > "build/disk-$name.bad"
  opts=${opts/file=/file=blkdebug:build/disk-$name.bad:}
  # shellcheck disable=SC2046
  BOOT_DISK=none BOOT_WAIT=2 BOOT_TIMEOUT=150 BOOT_EXTRA="$opts" boot build/arcane.img "disk-$name-gone" \
    $(keys "cat /arcane/system/source/pair.jl" "cat /arcane/home/k.txt") pause1 mon:drive_del:dk pause1 \
    $(keys "cat /arcane/system/source/jlc.jl" "write /arcane/home/x.txt no") pause1 $(keys "help") pause1
  serial_has "disk-$name" "files, on $on"
  serial_has "disk-$name-again" "kept on $name"
  serial_has "disk-$name-again" "same"
  case $name in *4k) serial_has "disk-$name-again" "in blocks of 4096" ;; esac
  if python3 -c 'import sys; d, f = (open(p, "rb").read() for p in sys.argv[1:]); sys.exit(0 if d.count(f) == 2 else 1)' \
    "build/disk-$name.img" programs/jlc.jl
  then echo "PASS [disk-$name] the copy is on the disk as written"
  else echo "FAIL [disk-$name] the copy is not on the disk as written"; ok=0; fi
  serial_has "disk-$name-gone" "kept on $name"
  if [ "$(grep -c "cat: disk error" "build/disk-$name-gone.serial")" = "$errors" ]
  then echo "PASS [disk-$name-gone] a bad sector is an error, and so is a disk that is gone ($errors)"
  else echo "FAIL [disk-$name-gone] not $errors files that cannot be read"; ok=0; fi
  serial_has "disk-$name-gone" "write: disk error"
  serial_has "disk-$name-gone" "tasks"
  for b in "${boots[@]}"; do
    if grep -q "jinxed panic\|^panic:" "build/disk-$name$b.serial"; then echo "FAIL [disk-$name$b] unexpected panic"; ok=0; fi
  done
}
disk_kind virtio virtio0 "-device virtio-blk-pci,drive=dk"
disk_kind virtio-legacy virtio0 "-device virtio-blk-pci,drive=dk,disable-modern=on,disable-legacy=off"
disk_kind virtio-scsi scsi0 "-device virtio-scsi-pci -device scsi-hd,drive=dk,scsi-id=5,lun=3"
disk_kind virtio-scsi-legacy scsi0 "-device virtio-scsi-pci,disable-modern=on,disable-legacy=off -device scsi-hd,drive=dk"

# sd: SD cards behind a standard controller, for arcane's own files (a card
# of 16 MiB counts in bytes); then a card with FAT32 seen under /arcane/usb,
# and an exFAT one of 4 GiB put in its place, which counts in blocks.
# (QEMU's cards never say that a sector is bad: only the card that is gone
# is an error. Its eMMC cannot be plugged into a PC: not tested here.)
disk_kind sd sd0 "-device sdhci-pci -device sd-card,drive=dk" 1
# One of version 1, behind a controller with no ADMA2.
disk_kind sd-old sd0 "-device sdhci-pci,capareg=0x057034b4 -device sd-card,drive=dk,spec_version=1" 1
rm -f build/card.img build/card2.img
if ! PATH="$PATH:/usr/sbin" command -v mkfs.exfat mkfs.fat mcopy >/dev/null; then echo "SKIP [card] no mkfs.fat, mkfs.exfat or mcopy here"; else
PATH="$PATH:/usr/sbin"
truncate -s 64M build/card.img; mkfs.fat -F 32 build/card.img >/dev/null; mcopy -i build/card.img programs/pair.jl ::pair.jl
truncate -s 4G build/card2.img; mkfs.exfat build/card2.img >/dev/null
# shellcheck disable=SC2046
BOOT_EXTRA="-device sdhci-pci -drive if=none,id=card,format=raw,file=build/card.img -device sd-card,drive=card" boot build/arcane.img card \
  $(keys "ls /arcane/usb" "run same /arcane/usb/usb0/pair.jl /arcane/system/source/pair.jl" \
    "cat /arcane/system/source/jlc.jl > /arcane/usb/usb0/jlc.jl") mon:change:card:build/card2.img:raw pause1 \
  $(keys "ls /arcane/usb" "cat /arcane/system/source/jlc.jl > /arcane/usb/usb1/jlc.jl" "cat /arcane/usb/usb0/pair.jl") mon:eject:-f:card pause1 \
  $(keys "ls /arcane/usb") pause1
serial_has card "card: sd0 is FAT32, in /arcane/usb/usb0"
serial_has card "same"
serial_has card "card: sd0 is exFAT, in /arcane/usb/usb1"
serial_has card "cat: not found: /arcane/usb/usb0/pair.jl"
serial_has card "(empty)"
if MTOOLS_SKIP_CHECK=1 mcopy -n -i build/card.img ::jlc.jl - | cmp -s - programs/jlc.jl && fsck.fat -n build/card.img >/dev/null
then echo "PASS [card] the FAT32 card has what was copied, and is sound"
else echo "FAIL [card] the FAT32 card is not as it should be"; ok=0; fi
if fsck.exfat -n build/card2.img | grep -q "clean. directories 1, files 1"
then echo "PASS [card] the exFAT card is sound, with one file"
else echo "FAIL [card] the exFAT card is not as it should be"; ok=0; fi
fi
rm -f build/card.img build/card2.img

# pvscsi, mptsas, megasas, ufs: the same behind VMware's controller, LSI's
# (VMware's "LSI Logic SAS"), both kinds of MegaRAID, and on UFS, whose
# blocks are 4096 bytes.
disk_kind pvscsi scsi0 "-device pvscsi -device scsi-hd,drive=dk,scsi-id=2"
disk_kind mptsas scsi0 "-device mptsas1068 -device scsi-hd,drive=dk,scsi-id=2"
disk_kind megasas scsi0 "-device megasas -device scsi-hd,drive=dk"
disk_kind megasas2 scsi0 "-device megasas-gen2 -device scsi-hd,drive=dk,scsi-id=3"
disk_kind ufs scsi0 "-device ufs,id=u -device ufs-lu,bus=u,drive=dk"

# uas, usb-4k, nvme-4k: arcane's files on a USB disk that speaks UAS, in a USB
# 3 port and in a USB 2 one; and on a USB disk and an NVMe one of 4096-byte
# blocks.
disk_kind uas usb0 "-device qemu-xhci -device usb-uas,id=uas -device scsi-hd,bus=uas.0,drive=dk"
disk_kind uas-usb2 usb0 "-device qemu-xhci,p3=0 -device usb-uas,id=uas -device scsi-hd,bus=uas.0,drive=dk"
disk_kind usb-4k usb0 "-device qemu-xhci -device usb-bot,id=bot -device scsi-hd,bus=bot.0,lun=0,drive=dk,logical_block_size=4096,physical_block_size=4096"
disk_kind nvme-4k nvme0 "-device nvme,serial=arcane0,drive=dk,logical_block_size=4096,physical_block_size=4096"

# nvme-meta: arcane's files on NVMe disks whose blocks have metadata: 8
# bytes in a buffer of their own, 64 at the end of each block, and the
# checksums of "protection information", which the disk checks as it writes.
disk_kind nvme-meta nvme0 "-device nvme,id=n0,serial=arcane0 -device nvme-ns,bus=n0,drive=dk,ms=8"
disk_kind nvme-meta-in nvme0 "-device nvme,id=n0,serial=arcane0 -device nvme-ns,bus=n0,drive=dk,ms=64,mset=1,logical_block_size=4096,physical_block_size=4096"
disk_kind nvme-meta-pi nvme0 "-device nvme,id=n0,serial=arcane0 -device nvme-ns,bus=n0,drive=dk,ms=8,pi=1"

# nvme-many, disk-failing: two NVMe disks, one of several namespaces, with
# arcane's files on its third; and one that says it is failing, which a
# notification tells of, once.
rm -f build/nvme-empty.img && truncate -s 16M build/nvme-empty.img
cp build/arcane-disk.img build/nvme-files.img
rm -rf build/nvme-ext2 build/nvme-ext2.img && mkdir build/nvme-ext2 && echo 'over there' > build/nvme-ext2/hello.txt
/usr/sbin/mkfs.ext2 -q -F -d build/nvme-ext2 build/nvme-ext2.img 8M
# shellcheck disable=SC2046
BOOT_DISK=none BOOT_VGA=std BOOT_WAIT=3 BOOT_MENU="mon:qom-set:/machine/peripheral/n1:smart_critical_warning:4 ret" \
  BOOT_EXTRA="-drive if=none,id=e,format=raw,file=build/nvme-empty.img -drive if=none,id=f,format=raw,file=build/nvme-files.img -drive if=none,id=u,format=raw,file=build/nvme-ext2.img \
  -device nvme,id=n0,serial=arcane0 -device nvme-ns,bus=n0,drive=e,nsid=1 -device nvme-ns,bus=n0,drive=f,nsid=3 -device nvme,id=n1,serial=arcane1,drive=u" \
  boot build/arcane.img nvme-many pause3 $(keys "smart" "ls /arcane/usb" "cat /arcane/usb/nvme2/hello.txt" "write /arcane/home/k.txt kept") pause2 shot:nvme-failing
serial_has nvme-many "files, on nvme1"
serial_has nvme-many "nvme0: NVMe, QEMU NVMe Ctrl, 16 MiB"
serial_has nvme-many "failing: copy your files now"
serial_has nvme-many "over there"
serial_has nvme-many "notification: arcane: a disk is failing"
if [ "$(grep -c "a disk is failing" build/nvme-many.serial)" = 1 ]; then echo "PASS [nvme-many] it is told of once"
else echo "FAIL [nvme-many] it is not told of once"; ok=0; fi
if grep -aq "kept" build/nvme-files.img && ! tr -d '\0' < build/nvme-empty.img | grep -q .
then echo "PASS [nvme-many] the file is on the namespace it should be"
else echo "FAIL [nvme-many] the disks are not as they should be"; ok=0; fi
if grep -q "jinxed panic" build/nvme-many.serial; then echo "FAIL [nvme-many] unexpected panic"; ok=0; fi
rm -rf build/nvme-empty.img build/nvme-files.img build/nvme-ext2.img build/nvme-ext2

# intel-raid: two disks of an Intel RAID, one of 4096-byte blocks, on plain
# controllers (as after RST or VMD was turned off): neither is shown.
python3 -c 'for n, size, at in (("nvme", 16 << 20, 2 * 4096), ("sata", 16 << 20, 2 * 512)):
    d = bytearray(size); d[-at:-at + 30] = b"Intel Raid ISM Cfg Sig. 1.3.00"; open(f"build/raid-{n}.img", "wb").write(d)'
sha256sum build/raid-nvme.img build/raid-sata.img > build/raid.sums
# shellcheck disable=SC2046
BOOT_EXTRA="-drive if=none,id=rn,format=raw,file=build/raid-nvme.img -drive if=none,id=rs,format=raw,file=build/raid-sata.img \
  -device nvme,serial=arcane0,drive=rn,logical_block_size=4096,physical_block_size=4096 -device ahci,id=ahci -device ide-hd,drive=rs,bus=ahci.0" \
  boot build/arcane.img intel-raid $(keys "smart" "write /arcane/home/k.txt kept") pause1
serial_has intel-raid "disks: nvme0 is part of an Intel RAID"
serial_has intel-raid "disks: sata0 is part of an Intel RAID"
serial_has intel-raid "files, on ata0"
if ! grep -Eq "(nvme0|sata0): (NVMe|AHCI)" build/intel-raid.serial && sha256sum -c --quiet build/raid.sums
then echo "PASS [intel-raid] neither is shown, nor written to"
else echo "FAIL [intel-raid] a disk of the RAID is used"; ok=0; fi
rm -f build/raid-nvme.img build/raid-sata.img build/raid.sums

# stick-4k: a USB stick of 4096-byte blocks, whose partition table and FAT
# count in them. (QEMU's usb-storage always says 512: usb-bot does not.)
if ! PATH="$PATH:/usr/sbin" command -v mkfs.fat mcopy >/dev/null; then echo "SKIP [stick-4k] no mkfs.fat or mcopy here"; else
PATH="$PATH:/usr/sbin"
rm -f build/part-4k.img build/stick-4k.img
truncate -s 40M build/part-4k.img; mkfs.fat -F 16 -S 4096 -s 1 build/part-4k.img >/dev/null
mcopy -i build/part-4k.img programs/pair.jl ::pair.jl
python3 -c 'import struct; p = open("build/part-4k.img", "rb").read(); d = bytearray(1 << 20)
d[446:462] = struct.pack("<B3xB3xII", 0, 6, 256, len(p) // 4096); d[510:512] = b"\x55\xaa"; open("build/stick-4k.img", "wb").write(d + p)'
# shellcheck disable=SC2046
BOOT_EXTRA="-device qemu-xhci -drive if=none,id=st,format=raw,file=build/stick-4k.img -device usb-bot,id=bot -device scsi-hd,bus=bot.0,lun=0,drive=st,logical_block_size=4096,physical_block_size=4096" \
  boot build/arcane.img stick-4k $(keys "ls /arcane/usb/usb0" "run same /arcane/usb/usb0/pair.jl /arcane/system/source/pair.jl" "cat /arcane/system/source/jlc.jl > /arcane/usb/usb0/jlc.jl") pause1
serial_has stick-4k "usb: usb0 partition 1 is FAT16, in /arcane/usb/usb0"
serial_has stick-4k "same"
dd if=build/stick-4k.img of=build/part-4k.img bs=1M skip=1 status=none
if MTOOLS_SKIP_CHECK=1 mcopy -n -i build/part-4k.img ::jlc.jl - | cmp -s - programs/jlc.jl && fsck.fat -n build/part-4k.img >/dev/null
then echo "PASS [stick-4k] it has what was copied, and is sound"
else echo "FAIL [stick-4k] it is not as it should be"; ok=0; fi
rm -f build/part-4k.img build/stick-4k.img
fi

# trim, smart: a deleted file's sectors are given back to the disk (QEMU
# makes a hole there in the image, which reads as zeros), and what each disk
# says of itself.
trim() {
  local name=$1 opts=$2
  cp build/arcane-disk.img "build/trim-$name.img"
  # shellcheck disable=SC2046
  BOOT_DISK=none BOOT_EXTRA="-drive if=none,id=dk,format=raw,discard=unmap,file=build/trim-$name.img $opts" \
    boot build/arcane.img "trim-$name" $(keys "smart" "delete /arcane/system/source/jlc.jl") pause1
  if python3 -c 'import sys; d, f = (open(p, "rb").read() for p in sys.argv[1:]); sys.exit(any(f[i:i + 512] in d for i in range(0, len(f) - 511, 4096)))' \
    "build/trim-$name.img" programs/jlc.jl
  then echo "PASS [trim-$name] the deleted file is no longer on the disk"
  else echo "FAIL [trim-$name] the deleted file is still on the disk"; ok=0; fi
  rm -f "build/trim-$name.img"
}
trim sata "-device ahci,id=ahci -device ide-hd,drive=dk,bus=ahci.0"
trim nvme "-device nvme,serial=arcane0,drive=dk"
trim virtio "-device virtio-blk-pci,drive=dk"
trim scsi "-device virtio-scsi-pci -device scsi-hd,drive=dk"
trim uas "-device qemu-xhci -device usb-uas,id=uas -device scsi-hd,bus=uas.0,drive=dk"
serial_has trim-sata "sata0: AHCI, QEMU HARDDISK, $(disk_mib) MiB"
serial_has trim-sata "temperature:  31 °C"
serial_has trim-nvme "nvme0: NVMe, QEMU NVMe Ctrl, $(disk_mib) MiB"
serial_has trim-nvme "life left:    100%"
serial_has trim-virtio "says nothing of its health"
serial_has trim-uas "usb0: USB (UAS), QEMU QEMU HARDDISK, $(disk_mib) MiB"
# shellcheck disable=SC2046
boot build/arcane.img smart-ata $(keys "smart")
serial_has smart-ata "ata0: ATA, QEMU HARDDISK, $(disk_mib) MiB"
serial_has smart-ata "health:       good"

# install-virtio, install-4k, install-usb-4k, install-sd: arcane.iso puts arcane
# on a virtual machine's disk, on an NVMe and a USB disk of 4096-byte blocks
# (the firmware counts in them), and on an SD card; then each starts by
# itself, twice. (The test machine's firmware does not start from SD cards:
# jinxed comes from arcane.img there, and finds the card's files.)
install_on() {
  local name=$1 on=$2 from=${4-extra} size=${5:-128} pw="a r c a n e minus t e s t" opts="-drive if=none,id=it,format=raw,file=build/target-$1.img $3"
  rm -f "build/target-$name.img" && truncate -s "${size}M" "build/target-$name.img"
  # shellcheck disable=SC2046
  BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$opts" \
    boot build/arcane.img "install-$name" tab right tab right right ret ret pause1 a r i tab $pw tab $pw \
    ret pause3 pause30
  serial_has "install-$name" "installer: $on, $size MiB"
  serial_has "install-$name" "installer: done"
  # shellcheck disable=SC2046
  BOOT_EFI=$from BOOT_DISK=none BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$opts" boot build/arcane.img "installed-$name" \
    $(keys "arcane-test") pause4 $(keys "write /arcane/home/p.txt kept on $name")
  # shellcheck disable=SC2046
  BOOT_EFI=$from BOOT_DISK=none BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$opts" boot build/arcane.img "installed-$name-2" \
    $(keys "arcane-test") pause4 $(keys "cat /arcane/home/p.txt" "smart")
  serial_has "installed-$name" "$(disk_files 2) files (partition 2), on $on"
  serial_has "installed-$name-2" "kept on $name"
  case $name in *4k) serial_has "installed-$name-2" "in blocks of 4096" ;; esac
  if grep -q "jinxed panic\|^panic:" "build/install-$name.serial" "build/installed-$name.serial" "build/installed-$name-2.serial"; then
    echo "FAIL [install-$name] unexpected panic"; ok=0
  fi
  case $name in big*) gpt_is_right "$name" ;; esac
  rm -f "build/target-$name.img"
}
install_on virtio virtio0 "-device virtio-blk-pci,drive=it"
install_on 4k nvme0 "-device nvme,serial=arcane0,drive=it,logical_block_size=4096,physical_block_size=4096"
install_on usb-4k usb0 "-device qemu-xhci -device usb-bot,id=bot -device scsi-hd,bus=bot.0,lun=0,drive=it,logical_block_size=4096,physical_block_size=4096"
install_on sd sd0 "-device sdhci-pci -device sd-card,drive=it" ""

# install-big-nvme, install-big-sata, install-big-scsi: the same on disks of
# 3 TiB (their images are holes), past what an MBR and 32 bits can count: a
# GPT goes on them, and both its copies are right.
big=$((3 << 20))
gpt_is_right() {
  if python3 - "build/target-$1.img" <<'PY'
import os, struct, sys, zlib
f = open(sys.argv[1], "rb")
size = os.path.getsize(sys.argv[1])
def at(o, n):
    f.seek(o)
    return f.read(n)
mbr = at(0, 512)
assert mbr[450] == 0xEE and mbr[510:] == b"\x55\xaa"
b = 512 if at(512, 8) == b"EFI PART" else 4096
tables = []
for here, other in ((1, size // b - 1), (size // b - 1, 1)):
    h = bytearray(at(here * b, 92))
    _, _, n, crc, _, me, twin, first, last, _, where, count, each, table = struct.unpack("<8sIIIIQQQQ16sQIII", h)
    h[16:20] = bytes(4)
    t = at(where * b, count * each)
    assert (n, me, twin, crc, table) == (92, here, other, zlib.crc32(h), zlib.crc32(t))
    parts = sorted(struct.unpack_from("<QQ", t, i + 32) for i in range(0, len(t), each) if any(t[i:i + 16]))
    assert len(parts) == 2 and first <= parts[0][0] and parts[0][1] < parts[1][0] and parts[1][1] <= last
    assert (parts[1][1] - parts[1][0]) * b > 2 << 40, "arcane has the whole disk"
    tables.append(t)
assert tables[0] == tables[1]
PY
  then echo "PASS [install-$1] the GPT is right"
  else echo "FAIL [install-$1] the GPT is wrong"; ok=0; fi
}
install_on big-nvme nvme0 "-device nvme,serial=arcane0,drive=it" extra $big
install_on big-nvme-4k nvme0 "-device nvme,serial=arcane0,drive=it,logical_block_size=4096,physical_block_size=4096" extra $big
install_on big-sata sata0 "-device ahci,id=ahci -device ide-hd,drive=it,bus=ahci.0" extra $big
install_on big-scsi scsi0 "-device virtio-scsi-pci -device scsi-hd,drive=it,logical_block_size=4096,physical_block_size=4096" extra $big

# big-far: partitions 2.5 TiB from the start of a disk, found by its GPT: a
# FAT32 on a USB disk, read and written, an ext4 on a SATA disk and an NTFS on
# an NVMe disk, read.
far=$((5 << 30))
rm -rf build/far-files build/far-ext4 && mkdir build/far-files && cp programs/jlc.jl build/far-files/
/usr/sbin/mkfs.ext4 -q -F -d build/far-files build/far-ext4 24M
python3 tools/sparse.py unpack jinxed/src/fat/fixtures/fat32.sparse build/far-fat
python3 tools/sparse.py unpack jinxed/src/ntfs/fixtures/ntfs.sparse build/far-ntfs
for kind in fat ext4 ntfs; do
  python3 - build/far-$kind.img $far build/far-$kind <<'PY'
import struct, sys, uuid, zlib
to, at, fat = sys.argv[1], int(sys.argv[2]), open(sys.argv[3], "rb").read()
n = 6 << 30
u = lambda i: uuid.UUID(int=i).bytes_le
entry = uuid.UUID("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7").bytes_le + u(7) + struct.pack("<QQQ", at, at + len(fat) // 512 - 1, 0) + "far".encode("utf-16-le").ljust(72, b"\0")
table = entry.ljust(128 * 128, b"\0")
def head(here, other, where):
    h = bytearray(struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, here, other, 34, n - 34, u(9), where, 128, 128, zlib.crc32(table)))
    h[16:20] = struct.pack("<I", zlib.crc32(h))
    return bytes(h)
mbr = bytearray(512)
mbr[446:462] = struct.pack("<B3sB3sII", 0, b"\0\2\0", 0xEE, b"\xff" * 3, 1, 0xFFFFFFFF)
mbr[510:] = b"\x55\xaa"
with open(to, "wb") as f:
    f.truncate(n * 512)
    for lba, b in ((0, mbr), (1, head(1, n - 1, 2)), (2, table), (at, fat), (n - 33, table), (n - 1, head(n - 1, 1, n - 33))):
        f.seek(lba * 512)
        f.write(b)
PY
done
# shellcheck disable=SC2046
BOOT_WAIT=3 BOOT_EXTRA="$(sata_disk build/far-ext4.img) $(nvme_disk build/far-ntfs.img) -device qemu-xhci -device usb-bot,id=bot -drive if=none,id=sc,format=raw,file=build/far-fat.img -device scsi-hd,bus=bot.0,lun=0,drive=sc" \
  boot build/arcane.img big-far $(keys "ls /arcane/usb" "cat /arcane/usb/usb0/hello.txt" "cat /arcane/usb/nvme0p1/hello.txt" "cp /arcane/usb/sata0p1/jlc.jl /arcane/usb/usb0/far.jl" "run same /arcane/usb/usb0/far.jl /arcane/system/source/jlc.jl") pause2
serial_has big-far "disk: sata0 partition 1 is ext4, in /arcane/usb/sata0p1 (read only)"
serial_has big-far "hello from an NTFS disk"
if grep -q "^same$" build/big-far.serial; then echo "PASS [big-far] what was copied is read back"
else echo "FAIL [big-far] what was copied is not read back"; ok=0; fi
dd if=build/far-fat.img of=build/far-fat bs=1M skip=$((far >> 11)) count=$(($(stat -c %s build/far-fat) >> 20)) conv=notrunc status=none
if MTOOLS_SKIP_CHECK=1 mcopy -n -i build/far-fat ::far.jl - 2>/dev/null | cmp -s - programs/jlc.jl && /usr/sbin/fsck.fat -n build/far-fat >/dev/null
then echo "PASS [big-far] the FAT partition has what was copied, and is sound"
else echo "FAIL [big-far] the FAT partition is not as it should be"; ok=0; fi
if grep -q "jinxed panic" build/big-far.serial; then echo "FAIL [big-far] unexpected panic"; ok=0; fi
rm -rf build/far-*

# flush: a USB disk that cannot write out what it holds says so, and arcane
# does too (UAS, and the way of sticks); what it has can still be read.
printf '[inject-error]\nevent = "flush_to_disk"\niotype = "flush"\nerrno = "5"\nonce = "off"\n' > build/flush.bad
for kind in uas bot; do
  cp build/arcane-disk.img build/flush.img
  # shellcheck disable=SC2046
  BOOT_DISK=none BOOT_WAIT=3 BOOT_EXTRA="-drive if=none,id=dk,format=raw,file=blkdebug:build/flush.bad:build/flush.img -device qemu-xhci -device usb-$kind,id=u -device scsi-hd,bus=u.0,lun=0,drive=dk" \
    boot build/arcane.img "flush-$kind" $(keys "write /arcane/home/x.txt no") pause3 $(keys "cat /arcane/system/source/pair.jl") pause1
  serial_has "flush-$kind" "files, on usb0"
  serial_has "flush-$kind" "write: disk error"
  serial_has "flush-$kind" "$(head -c 30 programs/pair.jl | head -1)"
done
rm -f build/flush.img build/flush.bad

# install-many: more disks than the installer shows at a time: the sixth is on
# the next page.
many="-device virtio-scsi-pci"
for i in 1 2 3 4 5 6; do many+=" -drive if=none,id=m$i,driver=null-co,size=128M,read-zeroes=on -device scsi-hd,drive=m$i,scsi-id=$i"; done
# shellcheck disable=SC2046
BOOT_EFI=cd BOOT_VGA=std BOOT_WAIT=2 BOOT_EXTRA="$many" boot build/arcane.img install-many tab right tab right right ret pause1 \
  down down down down down pause1 shot:install-many
for i in 0 5; do serial_has install-many "installer: scsi$i, 128 MiB"; done

# old_usb NAME DEVICES...: arcane on an older USB controller, whose bus is u.0,
# with DEVICES, and a keyboard on its first port. It types, the mouse opens the menu, the keyboard is taken
# out and another types; then a FAT32 stick is plugged into port STICK, read
# and written (a big file too), and taken out.
old_usb() {
  local name=$1 kbd=${KBD:-usb-kbd}; shift
  python3 tools/sparse.py unpack jinxed/src/fat/fixtures/fat32.sparse "build/$name.img"
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_TIMEOUT=200 BOOT_EXTRA="-machine pc,i8042=off $* -device $kbd,bus=u.0,port=1,id=k1 \
    -drive if=none,id=stick,format=raw,file=build/$name.img" \
    boot build/arcane.img "$name" $(keys "ls") $(mouse 40,780 click "shot:$name-menu") esc pause1 \
    mon:device_del:k1 pause2 "mon:device_add:$kbd,bus=u.0,port=1,id=k2" pause2 $(keys "cat notes.txt") \
    "mon:device_add:usb-storage,bus=u.0,port=${STICK:-2.1},drive=stick,id=s1" pause4 $(keys "cat /arcane/usb/usb0/hello.txt" \
    "cp /arcane/system/programs/tabi.jx /arcane/usb/usb0" "cp /arcane/usb/usb0/tabi.jx back.jx" "ls") pause8 mon:device_del:s1 pause2 $(keys "ls /arcane/usb")
  serial_has "$name" ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
  serial_has "$name" "arcane is written from scratch: no Linux, Unix or BSD inside."
  serial_has "$name" "hello from a FAT stick"
  serial_has "$name" "back.jx"
  pixel "$name-menu" 200 319 161020
  if ! command -v mtype >/dev/null 2>&1; then echo "SKIP [$name] the stick is not read again: no mtools"
  elif MTOOLS_SKIP_CHECK=1 mtype -i "build/$name.img" ::tabi.jx | cmp -s - build/root/arcane/system/programs/tabi.jx; then echo "PASS [$name] a big file is whole on the stick"
  else echo "FAIL [$name] the big file is not whole on the stick"; ok=0; fi
  if grep -q "jinxed panic" "build/$name.serial"; then echo "FAIL [$name] unexpected panic"; ok=0; fi
  rm -f "build/$name.img"
}

# usb-uhci: a UHCI controller (Intel's and VIA's USB 1), nothing else.
old_usb usb-uhci -device piix3-usb-uhci,id=u -device usb-hub,bus=u.0,port=2 -device usb-mouse,bus=u.0,port=2.3
serial_has usb-uhci "usb: UHCI, 2 ports, 1 keyboards, 1 mice, 1 hubs"
serial_has usb-uhci "usb: UHCI port 1 unplugged"
serial_has usb-uhci "usb: UHCI port 1: 1 keyboards, 0 mice, 0 hubs"
serial_has usb-uhci "usb: UHCI port 2.1: 0 keyboards, 0 mice, 0 hubs, 1 disks"
serial_has usb-uhci "usb: UHCI port 2.1 unplugged"

# usb-ohci: an OHCI one (the other makers').
old_usb usb-ohci -device pci-ohci,id=u -device usb-hub,bus=u.0,port=2 -device usb-mouse,bus=u.0,port=2.3
serial_has usb-ohci "usb: OHCI, 3 ports, 1 keyboards, 1 mice, 1 hubs"
serial_has usb-ohci "usb: OHCI port 2.1: 0 keyboards, 0 mice, 0 hubs, 1 disks"
serial_has usb-ohci "usb: OHCI port 2.1 unplugged"

# usb-ehci: an EHCI one alone, with high-speed devices in its own ports.
STICK=3 old_usb usb-ehci -device usb-ehci,id=u -device usb-mouse,bus=u.0,port=2
serial_has usb-ehci "usb: EHCI, 6 ports, 1 keyboards, 1 mice, 0 hubs"
serial_has usb-ehci "usb: EHCI port 1 unplugged"
serial_has usb-ehci "usb: EHCI port 3: 0 keyboards, 0 mice, 0 hubs, 1 disks"

# usb-ich9: an EHCI controller with its UHCI companions, as in PCs from 2003
# to 2010: the full-speed keyboard and hub are left to the companions, at
# boot and after; the stick is the EHCI one's.
KBD=usb-kbd,usb_version=1 STICK=3 old_usb usb-ich9 -device ich9-usb-ehci1,id=u,multifunction=on,addr=0x1d.7 \
  -device ich9-usb-uhci1,masterbus=u.0,firstport=0,multifunction=on,addr=0x1d.0 -device ich9-usb-uhci2,masterbus=u.0,firstport=2,addr=0x1d.1 \
  -device ich9-usb-uhci3,masterbus=u.0,firstport=4,addr=0x1d.2 -device usb-hub,bus=u.0,port=2 -device usb-mouse,bus=u.0,port=2.3
serial_has usb-ich9 "usb: EHCI, 6 ports, 0 keyboards, 0 mice, 0 hubs"
serial_has usb-ich9 "usb: UHCI, 2 ports, 1 keyboards, 1 mice, 1 hubs"
serial_has usb-ich9 "usb: UHCI port 1: 1 keyboards, 0 mice, 0 hubs"
serial_has usb-ich9 "usb: EHCI port 3: 0 keyboards, 0 mice, 0 hubs, 1 disks"

# The socket tests/usb/qmp.py talks to.
qmp() { echo "-qmp unix:build/qmp.sock,server=on,wait=off"; }

# usb-refused: devices arcane has no use for, before a keyboard, on each of
# the older controllers and on a hub: they must not answer in its place.
# Then a keyboard that does not take its lights is told of them once; one
# that says nothing costs little, and less and less often; and the PS/2
# keyboard's lights are set at the start, whatever the firmware left.
mkdir -p build/mtp
# shellcheck disable=SC2046
BOOT_EXTRA="-machine pc,i8042=off \
  -device piix3-usb-uhci,id=u -device usb-ccid,bus=u.0,port=1 -device usb-hub,bus=u.0,port=2 \
  -device usb-ccid,bus=u.0,port=2.1 -device usb-kbd,bus=u.0,port=2.2 \
  -device pci-ohci,id=o -device usb-ccid,bus=o.0,port=1 -device usb-kbd,bus=o.0,port=2 \
  -device usb-ehci,id=e -device usb-mtp,rootdir=$PWD/build/mtp,bus=e.0,port=1 -device usb-kbd,bus=e.0,port=2" \
  boot build/arcane.img usb-refused $(keys "echo it types")
for line in "usb: UHCI, 2 ports, 1 keyboards, 0 mice, 1 hubs" "usb: OHCI, 3 ports, 1 keyboards" "usb: EHCI, 6 ports, 1 keyboards" "jsh> echo it types"; do
  serial_has usb-refused "$line"
done
rm -rf build/mtp build/ps2.trace
usb_devices deaf mute
again="usb:mute=gone pause0.5 usb:mute=back pause0.5"
# shellcheck disable=SC2046,SC2086
BOOT_WAIT=0 BOOT_EXTRA="-trace pckbd_kbd_write_data -D build/ps2.trace -device piix3-usb-uhci,id=u $(usb_redir deaf bus=u.0,port=2) $(usb_redir mute)" \
  boot build/arcane.img usb-mute caps_lock pause1 caps_lock pause1 caps_lock pause1 caps_lock pause1 $(keys "echo it types") \
  mon:device_add:usb-redir,chardev=c-mute,bus=u.0,port=1,id=m until:port:1 pause1 $again pause0.5 $again pause0.5 $again
kill "$usb_pid"
serial_has usb-mute "usb: UHCI, 2 ports, 1 keyboards"
serial_has usb-mute "jsh> echo it types"
# count NAME OP GOT WANT WHAT: a number compared as `[` does
count usb-mute -eq "$(grep -c "21 09" build/usbdev/deaf.log)" 1 "times the deaf keyboard was told of its lights"
count usb-mute -eq "$(grep -c "UHCI port 1: 1 keyboards" build/usb-mute.serial)" 3 "tries of the mute one before it waits"
if grep -m1 -A1 "data 0xed" build/ps2.trace | grep -q "data 0x00"; then echo "PASS [usb-mute] the PS/2 lights are set at the start"
else echo "FAIL [usb-mute] the PS/2 lights are left as they were"; ok=0; fi
if grep -q "jinxed panic" build/usb-refused.serial build/usb-mute.serial; then echo "FAIL [usb-refused] unexpected panic"; ok=0; fi

# bluetooth: an adapter and devices played by tests/usb/bluetooth.py: a
# keyboard over LE, paired with the six digits it types (which it reads on
# COM1 as a person would on the screen), and a classic mouse, that opens the
# menu; junk harms nothing. After a restart the keyboard comes back, with
# another address; what has the mouse's address and not its key does not get
# in, the mouse does. No command shows their keys. One that is forgotten
# stays away.
radio() { local k; for k in "$@"; do echo "usb:dongle=$k"; done; }
usb_devices dongle
cp build/arcane-disk.img build/bluetooth-disk.img
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_UNTIL=20 BOOT_VGA=std BOOT_DISK=build/bluetooth-disk.img BOOT_EXTRA="-device qemu-xhci,id=x $(usb_redir dongle bus=x.0,port=1)" \
  boot build/arcane.img bluetooth until:bluetooth:on $(radio show,keys,mouse) $(keys "bluetooth scan") pause2 $(keys "bluetooth" "bluetooth pair 9") \
  pause2 $(keys "bluetooth") pause1 $(radio code,build/bluetooth.serial) until:keyboard:connected pause1 $(radio type,keys,echo_by_radio) pause1 \
  $(keys "bluetooth scan") pause2 $(keys "bluetooth pair 11") until:mouse:connected pause1 $(radio junk) pause1 \
  $(radio move,mouse,-127,127,0{,,,,,,,,,,} move,mouse,40,-20,0 move,mouse,0,0,1 move,mouse,0,0,0) pause1 shot:bluetooth-menu \
  $(radio move,mouse,0,0,1 move,mouse,0,0,0) pause1 $(keys "cat /arcane/system/bluetooth.txt") $(radio lose,keys) pause6 \
  $(radio type,keys,echo_back_again) pause1 $(radio key,mouse) pause1 $(keys "bluetooth")
for line in "usb: xHCI, 8 ports, 0 keyboards, 0 mice, 0 hubs, 1 bluetooth" "bluetooth: on, classic and LE, 0 paired" "  9  keyboard, not paired: Keys" \
  " 10  mouse, not paired: Mouse" "bluetooth: paired with C1:A0:B0:C0:D0:01 (P-256, code checked)" "jsh> echo by radio" "9  keyboard, connected, 87%: Keys" \
  "bluetooth: paired with 0C:11:22:33:44:01 (P-256, no code, its keys are ignored)" "bluetooth: mouse connected (keys: false, pointer: true, gamepad: false)" \
  "cat: this file is private" "jsh> echo back again" "11  mouse, paired: Mouse"; do
  serial_has bluetooth "$line"
done
pixel bluetooth-menu 200 319 161020
radio_has() { if grep -qF -- "$2" build/usbdev/dongle.log; then echo "PASS [$1] the adapter saw '$2'"; else echo "FAIL [$1] the adapter did not see '$2'"; ok=0; fi; }
radio_has bluetooth "Mouse: ended by the PC: 5"
echo dongle=show,keys,thief >> build/usbdev/say
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_UNTIL=20 BOOT_DISK=build/bluetooth-disk.img BOOT_EXTRA="-device qemu-xhci,id=x $(usb_redir dongle bus=x.0,port=1)" \
  boot build/arcane.img bluetooth-again until:keyboard:connected pause1 $(radio type,keys,echo_still_here) pause2 $(keys "bluetooth") $(radio show,keys,mouse) \
  $(keys "bluetooth connect 2") until:mouse:connected $(keys "bluetooth forget 1") pause2 $(keys "bluetooth" "bluetooth scan") pause2 $(keys "bluetooth" "bluetooth off") pause1
for line in "bluetooth: on, classic and LE, 2 paired" "jsh> echo still here" "Mouse: it lost the key of this PC: forget it and pair again" \
  "bluetooth: mouse connected" "  9  keyboard, not paired: Keys" "bluetooth: off"; do
  serial_has bluetooth-again "$line"
done
serial_lacks bluetooth-again "1  keyboard, paired"
radio_has bluetooth-again "Thief: ended by the PC: 5"
kill "$usb_pid"

# After a suspend the adapter starts again and the mouse comes back.
usb_devices dongle
echo dongle=show,mouse >> build/usbdev/say
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_UNTIL=20 BOOT_EXTRA="-device qemu-xhci,id=x $(usb_redir dongle bus=x.0,port=1)" \
  boot build/arcane.img bluetooth-sleep until:bluetooth:on $(keys "bluetooth scan") pause2 $(keys "bluetooth pair 9") until:mouse:connected pause1 $(keys "suspend") $(wake) until:awake:after pause6 \
  $(keys "bluetooth")
kill "$usb_pid"
serial_has bluetooth-sleep "suspend: awake after"
count bluetooth-sleep -eq "$(grep -ac "bluetooth: mouse connected" build/bluetooth-sleep.serial)" 2 "times the mouse connected"

# From the settings: search, and pair the mouse, the one device near. It is
# taken out with its adapter, and comes back with it.
usb_devices dongle
echo dongle=show,mouse >> build/usbdev/say
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_UNTIL=20 BOOT_VGA=std BOOT_EXTRA="-device qemu-xhci,id=x $(usb_redir dongle bus=x.0,port=1)" \
  boot build/arcane.img bluetooth-settings until:bluetooth:on $(mouse 302,782 click pause1 290,281 click pause1 1014,645 click pause2 shot:bluetooth-found 918,339 click) \
  until:mouse:connected pause1 shot:bluetooth-paired usb:dongle=gone pause1 shot:bluetooth-gone usb:dongle=back pause4
kill "$usb_pid"
for line in "settings: open" "bluetooth: paired with 0C:11:22:33:44:01" "bluetooth: an input is gone" "usb: port 5 unplugged" "usb: port 5: 0 keyboards, 0 mice, 0 hubs, 1 bluetooth" \
  "bluetooth: on, classic and LE, 1 paired"; do
  serial_has bluetooth-settings "$line"
done
count bluetooth-settings -eq "$(grep -ac "bluetooth: mouse connected" build/bluetooth-settings.serial)" 2 "times the mouse connected"

# bluetooth-hostile: on a UHCI controller, those that must not be paired
# with: they use the debug key, send ours back, have short keys (over LE and
# by the radio), show no code (the user says no) or want an old PIN. One
# nobody knows calls. An honest keyboard is paired after all of them. On the
# desktop: in text mode, scrolling holds the guest for 32 ms, and QEMU's UHCI
# then drops the events that wait.
usb_devices dongle
# shellcheck disable=SC2046
BOOT_TIMEOUT=200 BOOT_UNTIL=20 BOOT_VGA=std BOOT_EXTRA="-device piix3-usb-uhci,id=u $(usb_redir dongle bus=u.0,port=1)" \
  boot build/arcane.img bluetooth-hostile until:bluetooth:on $(radio show,debug,echo,short,plain,knob,pin call,knob) $(keys "bluetooth scan") pause4 $(keys "bluetooth") \
  $(for n in 9 10 11; do keys "bluetooth pair $n"; echo pause3; keys "bluetooth"; done) \
  $(keys "bluetooth pair 12") pause3 $(keys "bluetooth" "bluetooth no") pause1 $(keys "bluetooth pair 13") pause2 $(keys "bluetooth" "bluetooth yes") pause2 \
  $(keys "bluetooth" "bluetooth pair 14") pause3 $(keys "bluetooth") $(radio show,keys) $(keys "bluetooth scan") pause3 $(keys "bluetooth" "bluetooth pair 15") pause3 \
  $(keys "bluetooth") pause1 $(radio code,build/bluetooth-hostile.serial) until:keyboard:connected pause1 $(radio type,keys,echo_by_radio) pause1
kill "$usb_pid"
for line in "usb: UHCI, 2 ports, 0 keyboards, 0 mice, 0 hubs, 1 bluetooth" "Debug: not paired: it does not pair safely" "Echo: not paired: it does not pair safely" \
  "Short: not paired: its keys are too short to be safe" "Plain shows no code: anyone near could be it. Pair?" "Knob shows no code: anyone near could be it. Pair?" \
  "Knob: its keys are too short to be safe" "Pin: not paired: it does not pair safely" "jsh> echo by radio"; do
  serial_has bluetooth-hostile "$line"
done
count bluetooth-hostile -eq "$(grep -ac "bluetooth: paired with" build/bluetooth-hostile.serial)" 1 "devices paired"
radio_has bluetooth-hostile "a call refused: 15"
if grep -aq "jinxed panic" build/bluetooth.serial build/bluetooth-again.serial build/bluetooth-hostile.serial; then echo "FAIL [bluetooth-hostile] unexpected panic"; ok=0; fi
rm -f build/bluetooth-disk.img

# bluetooth-firmware: adapters that do nothing before they have their
# firmware, one after the other (tests/usb/firmware.py): each compares what it
# gets with the file, byte for byte, then has to work: Intel's AX200, on UHCI,
# and AX211, Realtek's RTL8761BU, MediaTek's MT7921, Qualcomm's QCA6174. Then
# one whose file is not on the disk, one that refuses it, and one that says
# anything; each time jinxed says so, and goes on.
usb_devices intel intel2 realtek mediatek atheros newer refuse wild
plug() { echo "mon:device_add:usb-redir,chardev=c-$1,bus=$2.0,port=1,id=$1 until:$3 pause2 mon:device_del:$1 pause1"; }
# shellcheck disable=SC2046
BOOT_TIMEOUT=400 BOOT_UNTIL=60 BOOT_VGA=std \
  BOOT_EXTRA="-device qemu-xhci,id=x -device piix3-usb-uhci,id=u $(for n in intel intel2 realtek mediatek atheros newer refuse wild; do usb_redir $n; done)" \
  boot build/arcane.img bluetooth-firmware $(plug intel u ibt-20-1-3.ddc) $(plug intel2 x ibt-0040-0041.ddc) $(plug realtek x Realtek,:started) \
  $(plug mediatek x MediaTek,:started) $(plug atheros x nvm_usb_00000302.bin) \
  mon:device_add:usb-redir,chardev=c-newer,bus=x.0,port=1,id=newer until:is:missing pause1 $(keys "bluetooth") pause1 mon:device_del:newer pause1 \
  $(plug refuse x refuses:its:firmware) $(plug wild x 8087:0032) pause5 $(keys "echo still here") pause1
kill "$usb_pid"
for line in "bluetooth: adapter 8087:0029" "ibt-20-1-9.sfi: this firmware file is missing" "bluetooth: the adapter refuses its firmware" "jsh> echo still here"; do
  serial_has bluetooth-firmware "$line"
done
count bluetooth-firmware -eq "$(grep -ac "bluetooth: on, classic and LE" build/bluetooth-firmware.serial)" 5 "adapters that work with their firmware"
count bluetooth-firmware -eq "$(cat build/usbdev/{intel,intel2,realtek,mediatek,atheros}.log | grep -c "as they should be")" 5 "files that arrived whole"
count bluetooth-firmware -eq "$(cat build/usbdev/*.log | grep -c "not the")" 0 "files that did not"
if grep -aq "jinxed panic" build/bluetooth-firmware.serial; then echo "FAIL [bluetooth-firmware] unexpected panic"; ok=0; fi

# bluetooth-mic: the microphone of headsets, which hears 500 Hz: one that
# knows mSBC, whose adapter refuses the first kind of link, records, then
# hears itself (alsaloop), then plays as well as before; one of long ago,
# that waits to be called, with CVSD. Both tell how full their battery is.
if [ -x build/alsa-tools/usr/bin/arecord ]; then
  bin=/arcane/linux/usr/bin
  for who in talker elder; do
    n=bluetooth-mic-$who; rm -f build/phones.wav build/voice.wav
    cp build/alsa.img build/phones-disk.img
    usb_devices dongle
    radio buffers,1021,8 show,$who | sed 's/^usb://' >> build/usbdev/say
    # shellcheck disable=SC2046
    BOOT_TIMEOUT=200 BOOT_UNTIL=20 BOOT_VGA=std BOOT_DISK=build/phones-disk.img BOOT_EXTRA="-device qemu-xhci,id=x $(usb_redir dongle bus=x.0,port=1)" \
      boot build/arcane.img "$n" until:bluetooth:on $(keys "bluetooth scan") pause2 $(keys "bluetooth pair 9") until:headset:ready pause1 \
      $(keys "bluetooth" "run $bin/arecord -d 3 -f S16_LE -r 48000 -c 2 1.wav") pause6 $(radio voice,$who,build/none.wav) \
      $(keys "run $bin/alsaloop -t 100000 -r 48000 -c 2 -f S16_LE") pause5 ctrl-c pause3 $(radio voice,$who,build/voice.wav wav,$who,build/none.wav) \
      $(keys "run $bin/aplay 1.wav") pause5 $(radio wav,$who,build/phones.wav) $(keys "echo still here") pause1
    kill "$usb_pid"
    for line in "bluetooth: microphone on" "bluetooth: microphone off" "$([ $who = talker ] && echo "headset ready (mSBC: true, microphone: true)" || echo "headset ready (mSBC: false, microphone: true)")" \
      "$([ $who = talker ] && echo "85%" || echo "40%")" "jsh> echo still here"; do serial_has "$n" "$line"; done
    for line in "voice: setting $([ $who = talker ] && echo 6 || echo 2)" "voice: setting 0" " 0 frames wrong" "its questions are answered"; do radio_has "$n" "$line"; done
    for check in "phones.wav 500:2700-3100" "voice.wav 500:3500-6500"; do
      # shellcheck disable=SC2086
      if python3 tools/check-sound.py build/$check > build/phones.check; then sed "s/\[sound\]/[$n]/" build/phones.check
      else sed "s/\[sound\]/[$n]/" build/phones.check; ok=0; fi
    done
    if grep -aq "jinxed panic" "build/$n.serial"; then echo "FAIL [$n] unexpected panic"; ok=0; fi
  done
  rm -f build/phones.wav build/voice.wav build/none.wav build/phones-disk.img
else echo "SKIP [bluetooth-mic] needs arecord (the part alsa)"; fi

# bluetooth-audio: headphones played by tests/usb/headphones.py, that decode
# what they are sent. They become the sound output, with a volume of their
# own, and the card comes back when they go; they call and ask for the sound
# themselves; with a slow radio they get fewer bits, and no gap. Then after a
# suspend; then those from before all that, whose buttons reach a program,
# after two that nobody can play to and junk on every channel, so much that
# an answer is lost and the stream has to be agreed on anew.
rm -f build/phones.wav
usb_devices dongle
bus="-device qemu-xhci,id=x $(usb_redir dongle bus=x.0,port=1)"
radio buffers,1021,8 show,phones | sed 's/^usb://' >> build/usbdev/say
# shellcheck disable=SC2046
BOOT_TIMEOUT=200 BOOT_UNTIL=20 BOOT_VGA=std BOOT_SOUND=build/bluetooth-audio.wav BOOT_EXTRA="$bus" \
  boot build/arcane.img bluetooth-audio until:bluetooth:on $(keys "run beep 440 500" "bluetooth scan") pause2 $(keys "bluetooth" "bluetooth pair 9") until:sound:now:Bluetooth pause2 \
  $(keys "run beep 660 2000") pause3 $(keys "volume") $(keys "volume 30") pause1 $(radio volume,phones,100) pause1 $(keys "volume" "bluetooth") \
  $(radio lose,phones) until:sound:now:AC pause1 $(keys "volume" "run beep 300 500") pause1 $(radio call,phones) until:sound:now:Bluetooth pause4 \
  $(keys "run beep 880 4000") pause5 $(radio slow,30000) $(keys "run beep 550 8000") pause9 $(radio wav,phones,build/phones.wav) pause3
kill "$usb_pid"
for line in "  9  audio, not paired: Phones" "bluetooth: paired with 0C:11:22:33:44:10 (P-256, no code, its keys are ignored)" "bluetooth: audio connected (48000 Hz, Joint, 16 blocks, 51 bits)" \
  "volume: 50%" "volume: 79%" "9  audio, connected: Phones" "volume: 80%" "notification: arcane: sound output"; do
  serial_has bluetooth-audio "$line"
done
for line in "Phones: volume 38" "Phones: the PC plays" "Phones: the PC gives sound" "Phones: written" " 0 times some were lost"; do radio_has bluetooth-audio "$line"; done
for check in "bluetooth-audio.wav 440:400-600 300:400-600" "phones.wav 660:1950-2050 880:3950-4050 550:7950-8050"; do
  # shellcheck disable=SC2086
  if python3 tools/check-sound.py build/$check > build/phones.check; then sed 's/\[sound\]/[bluetooth-audio]/' build/phones.check
  else sed 's/\[sound\]/[bluetooth-audio]/' build/phones.check; ok=0; fi
done
pool=$(sed -n 's/.*bitpool \([0-9]*\) to 51.*/\1/p' build/usbdev/dongle.log | tail -1)
count bluetooth-audio -lt "${pool:-99}" 40 "bits at least, with a slow radio"
late=$(grep -ao "latest packet -\?[0-9]*" build/usbdev/dongle.log | awk '{ print $3 }' | sort -n | tail -1)
count bluetooth-audio -lt "${late:-999}" 150 "ms that a packet came late at most"

rm -f build/phones.wav
usb_devices dongle
radio buffers,1021,8 show,phones | sed 's/^usb://' >> build/usbdev/say
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_UNTIL=20 BOOT_EXTRA="$bus" \
  boot build/arcane.img bluetooth-audio-sleep until:bluetooth:on $(keys "bluetooth scan") pause2 $(keys "bluetooth pair 9") until:audio:connected pause1 $(keys "suspend") $(wake) until:awake:after pause6 \
  $(keys "bluetooth" "run beep 700 1000") pause2 $(radio wav,phones,build/phones.wav) pause2
kill "$usb_pid"
serial_has bluetooth-audio-sleep "suspend: awake after"
count bluetooth-audio-sleep -eq "$(grep -ac "bluetooth: audio connected" build/bluetooth-audio-sleep.serial)" 2 "times the headphones connected"
if python3 tools/check-sound.py build/phones.wav 700:950-1050 > build/phones.check; then sed 's/\[sound\]/[bluetooth-audio-sleep]/' build/phones.check
else sed 's/\[sound\]/[bluetooth-audio-sleep]/' build/phones.check; ok=0; fi

rm -rf build/phones-root && cp -r build/root build/phones-root
[ -f build/linux-tests/wltest ] || tools/build-linux-tests.sh build/linux-tests >/dev/null
[ -f build/linux-tests/wltest ] && cp build/linux-tests/wltest build/phones-root/arcane/home/
rm -f build/phones-disk.img
jfs/target/release/mkjfs build/phones-disk.img build/phones-root >/dev/null
rm -f build/phones.wav
usb_devices dongle
radio buffers,1021,8 show,caps,mute,old | sed 's/^usb://' >> build/usbdev/say
# shellcheck disable=SC2046
BOOT_TIMEOUT=200 BOOT_UNTIL=20 BOOT_VGA=std BOOT_DISK=build/phones-disk.img BOOT_EXTRA="$bus" \
  boot build/arcane.img bluetooth-audio-old until:bluetooth:on $(keys "bluetooth scan") pause2 $(keys "bluetooth" "bluetooth pair 9") until:cannot:play pause1 $(keys "bluetooth") \
  $(keys "bluetooth pair 10") pause8 $(keys "bluetooth" "bluetooth pair 11") until:audio:connected pause3 $(radio junk) pause20 $(keys "bluetooth" "run beep 440 2000") pause3 \
  $(radio pause,old press,old,41) pause1 $(keys "volume" "run wltest") pause4 $(radio press,old,4B press,old,46) pause1 q pause1 $(radio wav,old,build/phones.wav) pause2
kill "$usb_pid"
for line in "Caps: arcane cannot play to it" "Mute: arcane cannot play to it" "bluetooth: audio connected (44100 Hz, Joint, 16 blocks, 53 bits)" "volume: 85%"; do
  serial_has bluetooth-audio-old "$line"
done
if [ -f build/linux-tests/wltest ]; then for k in 163 164; do serial_has bluetooth-audio-old "wl: key $k down"; done
else echo "SKIP [bluetooth-audio-old] its keys in a program: no wltest"; fi
if python3 tools/check-sound.py build/phones.wav 440:1950-2050 > build/phones.check; then sed 's/\[sound\]/[bluetooth-audio-old]/' build/phones.check
else sed 's/\[sound\]/[bluetooth-audio-old]/' build/phones.check; ok=0; fi
if grep -aq "jinxed panic" build/bluetooth-audio*.serial; then echo "FAIL [bluetooth-audio] unexpected panic"; ok=0; fi
rm -rf build/phones-root build/phones-disk.img

# usb-pads: gamepads, which Linux programs read in /dev/input (tests/usb/pad.c):
# a wired Xbox 360 one on xHCI; then, for an i386 program that waits for one
# to come, a HID one on a UHCI controller, taken out at the end.
rm -rf build/pad-root && cp -r build/root build/pad-root
headers="-idirafter /usr/include -idirafter /usr/include/x86_64-linux-gnu"
# shellcheck disable=SC2086
musl-gcc -static-pie -O2 -Wall $headers -o build/pad-root/arcane/home/pad tests/usb/pad.c
second=pad32
gcc -m32 -static-pie -O2 -Wall -o build/pad-root/arcane/home/pad32 tests/usb/pad.c 2>/dev/null || { echo "SKIP [usb-pads] no i386 program: no gcc -m32"; second=pad; }
rm -f build/pad-disk.img
jfs/target/release/mkjfs build/pad-disk.img build/pad-root >/dev/null
usb_devices xbox pad
zero=0000000000000000
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_DISK=build/pad-disk.img BOOT_EXTRA="-device qemu-xhci,id=x -device piix3-usb-uhci,id=u $(usb_redir xbox bus=x.0,port=1) $(usb_redir pad)" \
  boot build/arcane.img usb-pads $(keys "run pad") pause2 usb:xbox=001400100000$zero$zero usb:xbox=00140000ff00ff7f0080ff7f$zero \
  usb:xbox=001401000000$zero$zero usb:xbox=001410000000$zero$zero pause1 mon:device_del:xbox pause2 \
  $(keys "ls /arcane/linux/dev/input" "run $second") pause2 mon:device_add:usb-redir,chardev=c-pad,bus=u.0,port=1,id=hp pause3 \
  usb:pad=01ff8080800200 usb:pad=01008080801800 usb:pad=01008080800801 pause1 usb:pad=gone pause2 $(keys "echo still here")
kill "$usb_pid"
for line in "usb: xHCI, 8 ports, 0 keyboards, 0 mice, 0 hubs, 1 gamepads" "pad: event0 is 'Controller' (1), 045e:028e, 11 buttons, 8 axes" \
  "pad: x 0 in -32768..32767" "pad: button 130 = 1" "pad: button 130 = 0" "pad: axis 2 = 255" "pad: axis 0 = 32767" "pad: axis 1 = 32767" "pad: axis 4 = -1" \
  "pad: axis 11 = -1" "pad: button 13b = 1" "usb: port 5 unplugged" "pad: none yet" "usb: UHCI port 1: 0 keyboards, 0 mice, 0 hubs, 1 gamepads" \
  "pad: inotify says event0" "pad: event0 is 'Test Gamepad' (1), 0079:0011, 12 buttons, 6 axes" "pad: axis 0 = 255" "pad: axis 10 = 1" "pad: axis 10 = 0" \
  "pad: button 134 = 1" "pad: gone" "still here"; do
  serial_has usb-pads "$line"
done
if [ "$(grep -c "^pad: done" build/usb-pads.serial)" = 2 ]; then echo "PASS [usb-pads] both programs ended"
else echo "FAIL [usb-pads] a program did not end"; ok=0; fi
if grep "jinxed panic\|pad: events before\|pad: half\|pad: a \|pad: answers\|pad: not an\|pad: nothing" build/usb-pads.serial; then echo "FAIL [usb-pads] a panic, or a wrong answer"; ok=0; fi
rm -rf build/pad-root build/pad-disk.img

# usb-sdl: the SDL 2 library itself (the host's, from Ubuntu, with what it
# needs) finds the Xbox pad when it is plugged in, knows its buttons by its
# ids, and hears it go: as games do (tests/usb/sdl.c).
[ -d build/glibc-root ] || tools/build-linux-tests.sh build/linux-tests >/dev/null
sdl=/usr/lib/x86_64-linux-gnu/libSDL2-2.0.so.0
if [ -d build/glibc-root ] && [ -e "$sdl" ]; then
  rm -rf build/sdl-root && cp -r build/root build/sdl-root
  cp -r build/glibc-root/. build/sdl-root/arcane/linux/
  ldd "$sdl" | awk '$2 == "=>" && $3 ~ /^\// {print $3}' | xargs -I{} cp -L {} build/sdl-root/arcane/linux/lib/x86_64-linux-gnu/
  cp -L "$sdl" build/sdl-root/arcane/linux/lib/x86_64-linux-gnu/
  gcc -O2 -Wall -Wl,--allow-shlib-undefined -o build/sdl-root/arcane/home/sdl tests/usb/sdl.c "$sdl"
  rm -f build/sdl-disk.img
  jfs/target/release/mkjfs build/sdl-disk.img build/sdl-root >/dev/null
  usb_devices xbox
  zero=0000000000000000
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=150 BOOT_DISK=build/sdl-disk.img BOOT_EXTRA="-m 1G -device qemu-xhci,id=x $(usb_redir xbox)" \
    boot build/arcane.img usb-sdl $(keys "run sdl") pause8 mon:device_add:usb-redir,chardev=c-xbox,bus=x.0,port=1,id=xb pause3 \
    usb:xbox=001400100000$zero$zero usb:xbox=00140000ff00ff7f0080ff7f$zero usb:xbox=001400000000$zero$zero pause1 mon:device_del:xb pause2 $(keys "echo still here")
  kill "$usb_pid"
  for line in "sdl: 0 at first" "sdl: X360 Controller" "sdl: A down" "sdl: A up" "sdl: left stick at 32767" "sdl: left stick at 0" "sdl: taken out" "still here"; do
    serial_has usb-sdl "$line"
  done
  if grep -q "jinxed panic" build/usb-sdl.serial; then echo "FAIL [usb-sdl] unexpected panic"; ok=0; fi
  rm -rf build/sdl-root build/sdl-disk.img
else echo "SKIP [usb-sdl] no SDL 2 or 32-bit glibc on the host (libsdl2-2.0-0, tools/bootstrap.sh)"; fi

# usb-inputs: what the report descriptors tell: a keyboard that sends a bit a
# key (three at once), its lights, its volume keys; a mouse's side button and
# sideways wheel, in a Linux window; a touch screen opens the menu. Then the
# PS/2 mouse's side buttons.
usb_devices keys mouse touch
rm -rf build/inputs-root && cp -r build/root build/inputs-root
[ -f build/linux-tests/wltest ] || tools/build-linux-tests.sh build/linux-tests >/dev/null
[ -f build/linux-tests/wltest ] && cp build/linux-tests/wltest build/inputs-root/arcane/home/
rm -f build/inputs-disk.img
jfs/target/release/mkjfs build/inputs-disk.img build/inputs-root >/dev/null
type() { python3 tests/usb/devices.py type "$1"; }
none=00000000000000000000000000
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_MENU=pause5 BOOT_VGA=std BOOT_SOUND=build/usb-inputs.wav BOOT_DISK=build/inputs-disk.img BOOT_EXTRA="-m 1G -machine pc,i8042=off -device qemu-xhci,id=x \
  $(usb_redir keys bus=x.0,port=1) $(usb_redir mouse bus=x.0,port=2) $(usb_redir touch bus=x.0,port=3)" \
  boot build/arcane.img usb-inputs $(type "volume 50") usb:keys:2=02e900 usb:keys:2=020000 usb:keys:2=02e900 usb:keys:2=020000 $(type "volume") pause1 \
  $(type "echo ^big^ small") usb:keys=0100c001000000000000000000$(printf 0000) usb:keys=0100$none $(type "") pause1 \
  $(type "run wltest") pause4 usb:mouse=00acfe6aff0000 usb:mouse=08000000000000 usb:mouse=00000000000000 usb:mouse=00000000000001 pause1 $(type "q") pause2 \
  usb:touch=018000990f usb:touch=008000990f pause1 shot:usb-inputs-menu
kill "$usb_pid"
serial_has usb-inputs "usb: xHCI, 8 ports, 1 keyboards, 2 mice, 0 hubs"
serial_has usb-inputs "volume: 60%"
serial_has usb-inputs "BIG small"
serial_has usb-inputs "edc"
if grep -q "report 1: 0102" build/usbdev/keys.log && grep -q "report 1: 0100" build/usbdev/keys.log; then echo "PASS [usb-inputs] the caps lock light"
else echo "FAIL [usb-inputs] the caps lock light: $(tr '\n' ' ' <build/usbdev/keys.log)"; ok=0; fi
if [ -f build/linux-tests/wltest ]; then
  serial_has usb-inputs "wl: button 0x113"
  serial_has usb-inputs "wl: axis 1 10"
else echo "SKIP [usb-inputs] the mouse in a window: no wltest"; fi
pixel usb-inputs-menu 200 319 161020
if grep -q "jinxed panic" build/usb-inputs.serial; then echo "FAIL [usb-inputs] unexpected panic"; ok=0; fi
if [ -f build/linux-tests/wltest ]; then
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_DISK=build/inputs-disk.img BOOT_EXTRA="-m 1G $(qmp)" boot build/arcane.img ps2-buttons $(keys "run wltest") pause4 $(mouse 300,250) \
    qmp:btn=side qmp:btn=extra qmp:btn=wheel-down pause1 q
  for line in "mouse: PS/2 with a wheel" "wl: button 0x113" "wl: button 0x114" "wl: axis 0 10"; do serial_has ps2-buttons "$line"; done
fi
rm -rf build/inputs-root build/inputs-disk.img build/usb-inputs.wav

# touchpad: a Precision touchpad (on USB; those on I2C and Bluetooth go the
# same way from their reports on) is told to say where its fingers are, and
# moves the pointer, clicks, and scrolls a Linux window by the finger; again
# after a suspend. Then its rows in the settings.
usb_devices ptp
rm -rf build/touchpad-root && cp -r build/root build/touchpad-root
[ -f build/linux-tests/wltest ] || tools/build-linux-tests.sh build/linux-tests >/dev/null
if [ -f build/linux-tests/wltest ]; then
  cp build/linux-tests/wltest build/touchpad-root/arcane/home/
  rm -f build/touchpad-disk.img
  jfs/target/release/mkjfs build/touchpad-disk.img build/touchpad-root >/dev/null
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=200 BOOT_VGA=std BOOT_DISK=build/touchpad-disk.img BOOT_EXTRA="-m 1G -device qemu-xhci,id=x $(usb_redir ptp bus=x.0,port=1)" \
    boot build/arcane.img touchpad $(keys "run wltest") pause4 usb:ptp=move:-35:-15 pause1 usb:ptp=tap:1 pause1 usb:ptp=tap:2 pause1 usb:ptp=press:1 pause1 \
    usb:ptp=scroll:0:20 pause1 usb:ptp=scroll:30:0 pause1 q pause2 \
    $(keys "suspend") $(wake) until:awake:after pause4 $(keys "run wltest") pause4 usb:ptp=tap:2 pause1 q
  kill "$usb_pid"
  serial_has touchpad "usb: xHCI, 8 ports, 0 keyboards, 1 mice, 0 hubs"
  for line in "wl: button 0x110" "wl: button 0x111" "wl: axis source 1" "wl: axis 0 stop" "wl: axis 1 stop" "suspend: awake after"; do serial_has touchpad "$line"; done
  count touchpad -eq "$(grep -c "wl: button 0x111" build/touchpad.serial)" 2 "right clicks, one before and one after the suspend"
  count touchpad -eq "$(grep -c "wl: button 0x110" build/touchpad.serial)" 2 "left clicks: a tap and a press"
  count touchpad -eq "$(grep -c "report 3: 0303" build/usbdev/ptp.log)" 2 "times it was asked for its fingers"
  if grep -q "jinxed panic" build/touchpad.serial; then echo "FAIL [touchpad] unexpected panic"; ok=0; fi
else kill "$usb_pid"; echo "SKIP [touchpad] no wltest"; fi
usb_devices ptp
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_EXTRA="-device qemu-xhci,id=x $(usb_redir ptp bus=x.0,port=1)" \
  boot build/arcane.img touchpad-settings $(mouse 302,782 click pause1 290,409 click pause1 shot:touchpad-settings-1 572,376 click pause1 shot:touchpad-settings-2 1077,84 click pause1) \
  $(keys "cat /arcane/system/touchpad.txt")
kill "$usb_pid"
serial_has touchpad-settings "natural 0"
same_box touchpad-settings-1 touchpad-settings-2 550 360 50 30 not
rm -rf build/touchpad-root build/touchpad-disk.img

# tablets: absolute pointers, as virtual machines give: a USB one on EHCI
# and a virtio one; Wacom's, which is a mouse until told otherwise; a virtio
# keyboard and mouse.
tablet() { # NAME DEVICES...
  local name=$1; shift
  # shellcheck disable=SC2046
  BOOT_MENU=pause5 BOOT_VGA=std BOOT_EXTRA="$(qmp) $*" boot build/arcane.img "$name" pause1 qmp:abs=40,780 qmp:btn=left pause1 "shot:$name-menu" esc pause1 $(keys "ls")
  pixel "$name-menu" 200 319 161020
  serial_has "$name" ".tabi/  chime.wav  documents/  downloads/  notes.txt  pictures/  welcome.txt"
}
tablet usb-tablet -device usb-ehci,id=u -device usb-tablet,bus=u.0
serial_has usb-tablet "usb: EHCI, 6 ports, 0 keyboards, 1 mice, 0 hubs"
tablet wacom -device qemu-xhci -device usb-wacom-tablet
serial_has wacom "usb: xHCI, 8 ports, 0 keyboards, 1 mice, 0 hubs"
tablet virtio-tablet -machine pc,i8042=off -device virtio-keyboard-pci -device virtio-tablet-pci
serial_has virtio-tablet "input: virtio, 1 keyboards, 1 mice"
# shellcheck disable=SC2046
BOOT_MENU=pause5 BOOT_VGA=std BOOT_EXTRA="-machine pc,i8042=off -device virtio-keyboard-pci -device virtio-mouse-pci" \
  boot build/arcane.img virtio-mouse $(keys "ls") $(mouse 40,780 click shot:virtio-mouse-menu)
serial_has virtio-mouse "input: virtio, 1 keyboards, 1 mice"
pixel virtio-mouse-menu 200 319 161020

# ext4: a stick with a GPT, FAT and then ext4 (made by mkfs.ext4), plugged
# in after boot; and a SATA disk with an MBR: an ext4 that Linux did not
# unmount (its last changes are only in the journal: jinxed/src/ext4/fixtures),
# an ext2 in a logical partition, and one jinxed refuses; and an NVMe disk
# that is an ext2, with no table, whose superblock cannot be read the first
# time. Read by jsh, by a program and by a Linux one, copied to arcane's
# disk, never written.
if [ -x /usr/sbin/mkfs.ext4 ]; then
rm -rf build/ext4-files build/ext4-root && mkdir -p build/ext4-files/photos/2026 build/ext4-files/programs build/ext4-files/many
printf 'hello from ext4\n' >build/ext4-files/hello.txt
printf 'summer\n' >"build/ext4-files/photos/2026/été à Paris.txt"
printf 'a name of many words\n' >"build/ext4-files/$(printf 'long-%.0s' $(seq 40)).txt"
python3 -c 'import random, sys; random.seed(4); sys.stdout.buffer.write(random.randbytes(1500001))' >build/ext4-files/big.bin
cp build/root/arcane/system/programs/tabi.jx build/ext4-files/programs/
for i in $(seq 600); do echo "$i" >"build/ext4-files/many/note-$i.txt"; done
mkdir -p build/ext4-files/mine/shut
echo 'only jsh reads this' >build/ext4-files/mine/key
echo 'nor this' >build/ext4-files/mine/shut/inside
chmod 600 build/ext4-files/mine/key && chmod 700 build/ext4-files/mine/shut
ln -s ../photos/2026 build/ext4-files/programs/pictures
ln -s /hello.txt build/ext4-files/photos/link.txt
ln -s ../photos build/ext4-files/photos/round
rm -f build/ext4-part.img build/ext2-part.img build/ext4-large.img build/ext4-stick.img build/ext4-sata.img
/usr/sbin/mkfs.ext4 -q -F -d build/ext4-files build/ext4-part.img 24M
/usr/sbin/mkfs.ext2 -q -F -b 1024 -d build/ext4-files build/ext2-part.img 12M
/usr/sbin/mkfs.ext4 -q -F -b 65536 build/ext4-large.img 16M 2>/dev/null
python3 tools/sparse.py unpack jinxed/src/ext4/fixtures/dirty-ordered.sparse build/ext4-dirty.img
python3 tools/sparse.py unpack jinxed/src/fat/fixtures/fat32.sparse build/ext4-fat.img
python3 - <<'PY'
import struct, uuid, zlib
S = 512
def disk(mib, parts):
    d = bytearray(mib << 20)
    for start, _, file in parts:
        data = open(f"build/{file}.img", "rb").read()
        d[start * S:start * S + len(data)] = data
    return d
def entry(d, sector, i, kind, start, n):
    struct.pack_into("<B3sB3sII", d, sector * S + 446 + 16 * i, 0, b"\xfe\xff\xff", kind, b"\xfe\xff\xff", start, n)
    d[sector * S + 510:sector * S + 512] = b"\x55\xaa"
# The stick: a GPT with FAT32 and a Linux file system.
kinds = {"ext4-fat": "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "ext4-part": "0FC63DAF-8483-4772-8E79-3D69D8477DE4"}
parts = [(2048, 81920, "ext4-fat"), (83968, 49152, "ext4-part")]
d = disk(68, parts)
last = len(d) // S - 1
entry(d, 0, 0, 0xEE, 1, last)
table = b"".join(uuid.UUID(kinds[f]).bytes_le + uuid.UUID(int=s).bytes_le + struct.pack("<QQQ", s, s + n - 1, 0) + bytes(72) for s, n, f in parts).ljust(128 * 128, b"\0")
def header(at, other, entries):
    h = bytearray(struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, at, other, 34, last - 33, uuid.UUID(int=9).bytes_le, entries, 128, 128, zlib.crc32(table)))
    struct.pack_into("<I", h, 16, zlib.crc32(h))
    d[at * S:at * S + 92] = h
    d[entries * S:entries * S + len(table)] = table
header(1, last, 2)
header(last, 1, last - 32)
open("build/ext4-stick.img", "wb").write(d)
# The disk: an MBR, its second partition holding a logical one.
d = disk(40, [(2048, 8192, "ext4-dirty"), (12288, 24576, "ext2-part"), (43008, 32768, "ext4-large")])
entry(d, 0, 0, 0x83, 2048, 8192)
entry(d, 0, 1, 0x05, 10240, 30720)
entry(d, 0, 2, 0x83, 43008, 32768)
entry(d, 10240, 0, 0x83, 2048, 24576)
# The first one again: not mounted twice.
entry(d, 0, 3, 0x83, 2048, 8192)
open("build/ext4-sata.img", "wb").write(d)
PY
sha256sum build/ext4-stick.img build/ext4-sata.img build/ext2-part.img >build/ext4.sums
cp -r build/root build/ext4-root
musl-gcc -static-pie -O2 -Wall -o build/ext4-root/arcane/system/tree tests/linux/tree.c
rm -f build/ext4-disk.img
jfs/target/release/mkjfs build/ext4-disk.img build/ext4-root >/dev/null
# shellcheck disable=SC2046
BOOT_TIMEOUT=360 BOOT_MENU="" BOOT_DISK=build/ext4-disk.img BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0,port=2 \
  -drive if=none,id=stick,format=raw,file=build/ext4-stick.img $(sata_disk build/ext4-sata.img) $(nvme_disk build/ext2-part.img,file.driver=blkdebug,file.inject-error.0.event=read_aio,file.inject-error.0.sector=2,file.inject-error.0.once=on | sed 's/file=/file.image.filename=/')" \
  boot build/arcane.img ext4 pause8 $(keys "ls /arcane/usb" "cd /arcane/usb/sata0p1" "ls" "cat changed.txt" "cat old/link" "ls new | wc -w" "ls old" \
    "cd /arcane/usb/sata0p5" "cat hello.txt" "cat photos/2026/*" "run /arcane/system/tree /arcane/usb/sata0p5/mine" "cat mine/key") \
  mon:device_add:usb-storage,bus=xhci.0,port=1,drive=stick,id=s1 pause3 \
  $(keys "cd /arcane/usb/usb1" "ls" "cat programs/pictures/*" "cat photos/link.txt" "ls photos" "ls many | wc -w" "cat many/note-599.txt" \
    "run same programs/tabi.jx /arcane/system/programs/tabi.jx" "cp big.bin /arcane/home" "cp -r photos /arcane/home/ph" "find /arcane/home/ph" \
    "write hello.txt no" "rm hello.txt" "make here" "mv photos ph" "cp /arcane/home/notes.txt ." "run /arcane/system/tree /arcane/usb/usb1/photos" "cat hello.txt") \
  pause3 mon:device_del:s1 pause2 $(keys "ls /arcane/usb" "cat /arcane/usb/nvme0/hello.txt" "cat hello.txt")
serial_has ext4 "disk: sata0 partition 1 is ext4, in /arcane/usb/sata0p1 (read only)"
serial_has ext4 "disk: sata0 partition 5 is ext2, in /arcane/usb/sata0p5 (read only)"
serial_has ext4 "disk: nvme0 is ext2, in /arcane/usb/nvme0 (read only)"
serial_has ext4 "disk: nvme0 could not be read, tried again at the next look"
serial_has ext4 "disk: sata0 partition 3 is ext4, not opened: its blocks are larger than 4 KiB"
serial_has ext4 "usb: usb0 partition 1 is FAT32, in /arcane/usb/usb0"
serial_has ext4 "usb: usb0 partition 2 is ext4, in /arcane/usb/usb1 (read only)"
# The one read at the second try is mounted after.
serial_has ext4 "sata0p1/  sata0p5/  nvme0/"
# What is closed to others on a disk inside is closed to programs, not to jsh.
serial_has ext4 "tree: /arcane/usb/sata0p5/mine/key: Operation not permitted"
serial_has ext4 "tree: /arcane/usb/sata0p5/mine/shut: Operation not permitted"
if grep -q "mine/shut/inside" build/ext4.serial; then echo "FAIL [ext4] a program saw into a closed folder"; ok=0; fi
serial_has ext4 "only jsh reads this"
# The journal's changes, and what they took away.
serial_has ext4 "lost+found/  changed.txt  new/  old/"
serial_has ext4 "the new words, longer"
serial_has ext4 "moves"
serial_has ext4 "$(printf 'long-%.0s' $(seq 40)).txt"
serial_has ext4 "2026/  link.txt"
# What was copied is on arcane's disk as it was.
if python3 -c 'import sys; d, f = (open(p, "rb").read() for p in sys.argv[1:]); sys.exit(0 if d.count(f) == 1 else 1)' build/ext4-disk.img build/ext4-files/big.bin
then echo "PASS [ext4] a large file copied to arcane's disk"
else echo "FAIL [ext4] the large file is not on arcane's disk"; ok=0; fi
serial_has ext4 "/arcane/home/ph/2026/été à Paris.txt"
sum=$(python3 -c 'import functools; print(functools.reduce(lambda s, b: (s * 31 + b) & 0xffffffff, open("build/ext4-files/hello.txt", "rb").read(), 0))')
serial_has ext4 "tree: /arcane/usb/usb1/photos/link.txt 16 $sum whole"
serial_has ext4 "tree: /arcane/usb/usb1/photos/2026/été à Paris.txt 7"
serial_has ext4 "tree: a new file: refused"
for line in same 600 599; do
  if tr -d '\r' <build/ext4.serial | tr -d ' ' | grep -qx "$line"; then echo "PASS [ext4] serial has the line '$line'"
  else echo "FAIL [ext4] serial lacks the line '$line'"; ok=0; fi
done
for what in "write: can't change hello.txt" "rm: can't change hello.txt"; do serial_has ext4 "$what"; done
# Three files of it before the stick was out, one after (the NVMe disk's).
if [ "$(grep -c "hello from ext4" build/ext4.serial)" = 4 ]; then echo "PASS [ext4] read, and gone with the stick"
else echo "FAIL [ext4] not read, or not gone with the stick"; ok=0; fi
if sha256sum -c build/ext4.sums >/dev/null 2>&1; then echo "PASS [ext4] nothing was written"
else echo "FAIL [ext4] the disks were written to"; ok=0; fi
if grep -q "jinxed panic" build/ext4.serial; then echo "FAIL [ext4] unexpected panic"; ok=0; fi
else echo "SKIP [ext4] no mkfs.ext4 (e2fsprogs)"
fi

# ntfs: disks from Windows, read only (made by mkntfs and ntfs-3g,
# tools/make-ntfs-fixtures.sh): a stick plugged in after boot; the GPT
# partition of a SATA disk, with the smallest clusters; the logical
# partition of an NVMe disk with 2300 files in a folder, which is made here
# when ntfs-3g is; and a stick locked by BitLocker (its first sector is all
# jinxed looks at). Files in pieces, with holes and compressed are copied to
# arcane's disk, and compared there.
python3 tools/sparse.py unpack jinxed/src/ntfs/fixtures/ntfs.sparse build/ntfs.img
python3 tools/sparse.py unpack jinxed/src/ntfs/fixtures/ntfs-gpt.sparse build/ntfs-gpt.img
cp build/ntfs.img build/ntfs2.img
python3 -c 'f = open("build/ntfs-locked.img", "wb"); f.write(b"\xeb\x58\x90-FVE-FS-".ljust(510, b"\0") + b"\x55\xaa"); f.truncate(8 << 20)'
[ -f build/ntfs-big.img ] || tools/make-ntfs-fixtures.sh big build/ntfs-big.img >/dev/null 2>&1
ntfs_big="" ntfs_nvme=""
if [ -f build/ntfs-big.img ]; then
  cp --sparse=always build/ntfs-big.img build/ntfs-nvme.img
  ntfs_nvme=$(nvme_disk build/ntfs-nvme.img)
  ntfs_big=$(keys "clear" "cd /arcane/usb/nvme0p6" "ls many | wc -l" "ls many | tail -n 1" "cat many/1234*" "cat a/b/c/d/e/f/deep.txt" "cp pieces.bin /arcane/home/big-pieces.bin")
else echo "SKIP [ntfs] the large disk: no mkntfs or ntfs-3g here"; fi
# shellcheck disable=SC2046
BOOT_TIMEOUT=360 BOOT_MENU="" BOOT_EXTRA="-machine pc,i8042=off -device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0,port=2 \
  $(sata_disk build/ntfs-gpt.img) $ntfs_nvme -drive if=none,id=stick,format=raw,file=build/ntfs.img \
  -drive if=none,id=stick2,format=raw,file=build/ntfs2.img -drive if=none,id=locked,format=raw,file=build/ntfs-locked.img" \
  boot build/arcane.img ntfs pause8 mon:device_add:usb-storage,bus=xhci.0,port=1,drive=stick,id=s1 pause3 \
  $(keys "ls /arcane/usb" "cd /arcane/usb/usb0" "ls" "cat HELLO.TXT" "ls photos" "cat links/summer" "ls many | wc -l" "cat packed/text.txt | wc -l" \
    "cat packed/text.txt | tail -n 1" "cat wof.exe") pause1 vga:ntfs-read \
  $(keys "clear" "echo no > hello.txt" "echo new > new.txt" "mkdir folder" "rm hello.txt" "mv hello.txt bye.txt" "ls") pause1 vga:ntfs-only \
  $(keys "clear" "cp big.bin pieces.bin holes.bin /arcane/home" "cp packed/noise.bin /arcane/home" "cp -r Links /arcane/home/links" "ls /arcane/home/links" \
    "cat /arcane/home/links/gone" "cat /arcane/home/links/Pictures" "cat /arcane/home/links/hello" "cd links/pictures" "ls" "cd /arcane/home") \
  pause2 vga:ntfs-copy $ntfs_big pause2 vga:ntfs-big \
  $(keys "clear" "cd /arcane/usb/sata0p1" "ls" "cat links/hello" "cat packed/text.txt | tail -n 1" "cp packed/noise.bin /arcane/home/noise2.bin") pause2 vga:ntfs-sata \
  mon:device_del:s1 pause2 $(keys "clear" "cat /arcane/usb/usb0/hello.txt" "ls /arcane/usb") \
  mon:device_add:usb-storage,bus=xhci.0,port=1,drive=locked,id=s2 pause3 $(keys "ls /arcane/usb/usb1" "cat /arcane/usb/usb1/locked-by-BitLocker.txt") \
  mon:device_del:s2 pause2 mon:device_add:usb-storage,bus=xhci.0,port=1,drive=stick2,id=s3 pause3 $(keys "cat /arcane/usb/usb2/links/hello")
serial_has ntfs "usb: usb0 is NTFS, in /arcane/usb/usb0 (read only)"
serial_has ntfs "disk: sata0 partition 1 is NTFS, in /arcane/usb/sata0p1 (read only)"
screen_has ntfs-read "hello from an NTFS disk"
serial_has ntfs "été à Paris.txt"
screen_has ntfs-read "summer"
screen_has ntfs-read "     70"
screen_has ntfs-read "   5000"
screen_has ntfs-read "line 4999: the quick brown fox"
screen_has ntfs-read "cat: disk error"
screen_has ntfs-only "rm: can't change hello.txt"
screen_has ntfs-only "mkdir: can't change folder"
screen_has ntfs-copy "D:\\gone\\far"
screen_has ntfs-copy "C:\\Photos"
screen_has ntfs-copy "hello from an NTFS disk"
screen_has ntfs-sata "hello from an NTFS disk"
screen_has ntfs-sata "line 4999: the quick brown fox"
if [ -n "$ntfs_nvme" ]; then
  serial_has ntfs "disk: nvme0 partition 6 is NTFS, in /arcane/usb/nvme0p6 (read only)"
  screen_has ntfs-big "   2300"
  screen_has ntfs-big "2299 - a name long enough to fill the blocks of its folder.txt"
  screen_has ntfs-big "file 1234"
  screen_has ntfs-big "deep"
fi
serial_has ntfs "cat: not found: /arcane/usb/usb0/hello.txt"
serial_has ntfs "usb: usb0 is locked by BitLocker, in /arcane/usb/usb1"
serial_has ntfs "This disk is encrypted by BitLocker"
serial_has ntfs "usb: usb0 is NTFS, in /arcane/usb/usb2 (read only)"
# jfs keeps a file's sectors one after the other. (big.bin is copied twice:
# as itself, and through a link to it.)
if python3 - "$ntfs_nvme" <<'PY'
import sys
disk = open("build/test-disk.img", "rb").read()
x, noise = 1, bytearray()
for i in range(40000):
    x = (x * 1103515245 + 12345) & 0x7FFFFFFF
    noise.append(x >> 16 & 0xFF)
noise = bytes(noise) + bytes(200000) + b"tail"
files = {
    "big.bin": (bytes((i * 7 + i // 512) & 0xFF for i in range(70000)), 2),
    "pieces.bin": (b"".join(bytes((j * 13 + i) & 0xFF for j in range(512)) + bytes(3584) for i in range(90)), 1),
    "holes.bin": (b"start" + bytes((1 << 20) - 5) + b"end", 1),
    "noise.bin": (noise, 2),
}
if sys.argv[1]:
    files["big-pieces.bin"] = (b"".join(bytes([i & 0xFF]) * 512 for i in range(1600)), 1)
bad = [n for n, (want, times) in files.items() if disk.count(want) != times]
sys.exit("not whole: " + " ".join(bad) if bad else 0)
PY
then echo "PASS [ntfs] the copies are what was on the disks"
else echo "FAIL [ntfs] the copies are not what was on the disks"; ok=0; fi
python3 tools/sparse.py unpack jinxed/src/ntfs/fixtures/ntfs-gpt.sparse build/ntfs-was.img
if cmp -s build/ntfs.img build/ntfs2.img && cmp -s build/ntfs-gpt.img build/ntfs-was.img && { [ -z "$ntfs_nvme" ] || cmp -s build/ntfs-big.img build/ntfs-nvme.img; }; then echo "PASS [ntfs] nothing was written on them"
else echo "FAIL [ntfs] a disk was changed"; ok=0; fi
if grep -q "jinxed panic" build/ntfs.serial; then echo "FAIL [ntfs] unexpected panic"; ok=0; fi

# pictures: a drawing 24 groups deep as the wallpaper (the kernel's stack
# holds), then view and tabi with a GIF, a WebP (red for a while, then blue
# for good) and an SVG; one is damaged, which harms nothing.
rm -rf build/pics-root; cp -r build/root build/pics-root
python3 - build/pics-root/arcane/home/pictures <<'PY'
import sys
from pathlib import Path
from PIL import Image
to = Path(sys.argv[1])
to.mkdir(exist_ok=True)
frames = [Image.new("RGB", (200, 100), c) for c in ("#ff0000", "#0000ff")]
frames[0].save(to / "a.gif", save_all=True, append_images=frames[1:], duration=[14000, 100])
frames[0].save(to / "b.webp", save_all=True, append_images=frames[1:], duration=[14000, 100], loop=1, lossless=True)
Image.new("RGBA", (200, 100), (255, 0, 0, 128)).save(to / "c.webp", quality=90)
(to / "bad.gif").write_bytes((to / "a.gif").read_bytes()[:60])
deep = "<g opacity='.99' clip-path='url(#c)' stroke-dasharray='9 1'>" * 23
(to / "deep.svg").write_text(
    "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 128 80'><clipPath id='c'><path d='M0 0h128v80H0z'/></clipPath>"
    "<path d='M0 0h128v80H0z' fill='#204060'/>" + deep + "<path d='M0 0h64v80H0z' fill='url(#g)'/>" + "</g>" * 23 +
    "<linearGradient id='g'><stop stop-color='#fff'/><stop offset='1' stop-color='#fff'/></linearGradient></svg>")
(to / "draw.svg").write_text(
    "<svg xmlns='http://www.w3.org/2000/svg' width='200' height='100'><circle cx='50' cy='50' r='50' fill='#00c000'/></svg>")
(to / "page.html").write_text(
    "<body style='margin:0;background:#fff'>" + "".join(f"<div><img src={n}></div>" for n in ("a.gif", "b.webp", "c.webp", "draw.svg", "bad.gif")))
PY
printf 'accent 48b4dc\nwallpaper /arcane/home/pictures/deep.svg\n' > build/pics-root/arcane/system/appearance.txt
jfs/target/release/mkjfs build/pics.img build/pics-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/pics.img boot build/arcane.img pictures $(keys "run view pictures/a.gif") pause5 shot:pics-gif pause12 shot:pics-gif-end \
  esc pause1 $(keys "run view pictures/draw.svg") pause4 shot:pics-svg esc pause1 $(keys "run view pictures/bad.gif") pause3 shot:pics-bad \
  esc pause1 $(keys "run tabi /arcane/home/pictures/page.html") pause8 shot:pics-tabi pause14 shot:pics-tabi-end
serial_has pictures "wallpaper: /arcane/home/pictures/deep.svg (1280x800)"
pixel pics-gif 1240 60 204060
pixel pics-gif 720 380 ff0000
pixel pics-gif-end 720 380 0000ff
pixel pics-svg 400 400 00c000
for i in "100 140" "100 240"; do
  # shellcheck disable=SC2086
  pixel pics-tabi $i ff0000
  # shellcheck disable=SC2086
  pixel pics-tabi-end $i 0000ff
done
pixel pics-tabi 128 470 00c000
serial_has pictures "tabi: picture /arcane/home/pictures/c.webp 200x100"
if grep -q "jinxed panic\|^panic:" build/pictures.serial; then echo "FAIL [pictures] unexpected panic"; ok=0; fi
# A wallpaper of 140 bytes that would take minutes: it is refused at start.
echo "<svg width='64' height='40'><path stroke='red' stroke-linecap='round' stroke-width='9999' stroke-dasharray='1 0' d='M0-99999H1000000'/></svg>" > build/pics-root/arcane/home/pictures/trap.svg
printf 'accent 48b4dc\nwallpaper /arcane/home/pictures/trap.svg\n' > build/pics-root/arcane/system/appearance.txt
jfs/target/release/mkjfs build/pics.img build/pics-root >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=8 BOOT_DISK=build/pics.img boot build/arcane.img pictures-trap $(keys "run view pictures/draw.svg") pause4 shot:pics-trap
serial_has pictures-trap "wallpaper: /arcane/home/pictures/trap.svg: the picture is too big"
pixel pics-trap 400 400 00c000

# terminal: jyu as an xterm for Linux programs, and pseudo-terminals. Our own
# tests first (ptys, jobs, timers; colours, letters and answers), then, with
# Alpine's packages (tools/make-term.sh), unmodified bash, vim, nano, less,
# htop, Python and tmux, by the text on the PC's text screen, and by the mouse
# on the desktop.
tools/build-linux-tests.sh build/linux-tests >/dev/null
rm -rf build/terminal-root && cp -r build/root build/terminal-root
tp=build/terminal-root/arcane/home/linux
mkdir -p "$tp" && cp build/linux-tests/pty build/linux-tests/ptimer tests/linux/term.sh "$tp/"
for i in $(seq 60); do echo "line $i of sixty"; done > "$tp/sixty.txt"
echo "set mouse=a" > "$tp/mouse.vim"
term=
if [ -x build/term/root/bin/tty ] || tools/make-term.sh >/dev/null 2>&1; then term=1; cp -a build/term/root/. build/terminal-root/arcane/linux/; fi
rm -f build/terminal.img
jfs/target/release/mkjfs --links --free 32 build/terminal.img build/terminal-root >/dev/null
# shellcheck disable=SC2046
BOOT_DISK=build/terminal.img BOOT_WAIT=3 boot build/arcane.img terminal $(keys "cd linux" "run ptimer") pause5 $(keys "run pty") pause25
for line in "ptimer: ok" "pty: ok"; do serial_has terminal "$line"; done
if [ -n "$term" ]; then
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=300 BOOT_EXTRA="-m 1G" BOOT_DISK=build/terminal.img boot build/arcane.img terminal-text $(keys "cd linux" "run /arcane/linux/bin/bash") pause4 \
    $(keys "echo \$TERM \$((6*7))" "sleep 100") pause1 ctrl-z pause1 $(keys "jobs" "fg") pause1 ctrl-c pause1 $(keys "echo ended \$?" "stty size" "exit") pause2 vga:term-bash \
    $(keys "run /arcane/linux/usr/bin/vim new.txt") pause8 i $(keys "hello from vim") esc pause1 vga:term-vim $(keys ":wq") pause2 vga:term-after $(keys "cat new.txt") \
    $(keys "run /arcane/linux/usr/bin/nano new.txt") pause4 a b c pause1 vga:term-nano ctrl-x pause1 n pause1 \
    $(keys "run /arcane/linux/usr/bin/less sixty.txt") pause3 spc pause1 vga:term-less up pause1 vga:term-less2 q pause1 \
    $(keys "run /arcane/linux/usr/bin/htop") pause5 vga:term-htop q pause1 \
    $(keys "run /arcane/linux/usr/bin/python3") pause12 $(keys "6*7") up pause1 backspace 8 ret pause1 vga:term-python \
    $(keys "import os; os.system('sleep 100')") pause2 ctrl-c pause1 $(keys "'still ' + 'here'") pause1 vga:term-python2 ctrl-d pause2 \
    $(keys "run /arcane/linux/bin/bash -c 'sleep 100; echo not this'") pause2 ctrl-c pause1 $(keys "echo first was enough") \
    $(keys "run /arcane/linux/bin/bash term.sh deaf") pause2 ctrl-c ctrl-c pause1 ctrl-backslash pause1 $(keys "echo typed for it") ctrl-alt-c pause1 $(keys "echo stopped at last") pause1 vga:term-deaf \
    $(keys "run /arcane/linux/usr/bin/tmux") pause8 $(keys "tty") ctrl-b shift-5 pause2 $(keys "tty") pause1 vga:term-tmux ctrl-b d pause2 vga:term-end
  screen_has term-bash "xterm-256color 42"
  screen_has term-bash "[1]+  Stopped                    sleep 100"
  screen_has term-bash "ended 130"
  screen_has term-bash "25 80"
  screen_has term-vim "hello from vim"
  screen_has term-vim "~"
  # The screen it covered is there again.
  screen_has term-after "ended 130"
  serial_has terminal-text "hello from vim"
  screen_has term-nano "  GNU nano 9.4                        new.txt                         Modified"
  screen_has term-nano "abchello from vim"
  screen_has term-less "line 48 of sixty"
  screen_has term-less2 "line 24 of sixty"
  screen_has term-htop "F1Help  F2Setup F3SearchF4FilterF5Tree  F6SortByF7Nice -F8Nice +F9Kill  F10Quit"
  screen_has term-python "42"
  screen_has term-python ">>> 6*8"
  screen_has term-python "48"
  # Ctrl+C ends what Python runs, not Python; and what bash waits for.
  screen_has term-python2 "'still here'"
  screen_has term-deaf "first was enough"
  serial_lacks terminal-text "^not this"
  # Two do nothing to one that ignores it and waits for keys; Ctrl+Alt+C does.
  screen_has term-deaf "stopped at last"
  serial_lacks terminal-text "^typed for it"
  screen_has term-tmux "/dev/pts/0                              │/dev/pts/1"
  screen_has term-end "[detached (from session 0)]"
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=200 BOOT_VGA=std BOOT_EXTRA="-m 1G" BOOT_DISK=build/terminal.img boot build/arcane.img terminal-desktop $(keys "cd linux") $(mouse 316,262 down 416,278 up 640,400) ctrl-shift-c \
    $(keys "run /arcane/linux/bin/bash") pause4 c a s e spc shift-apostrophe ctrl-shift-v pause1 $(keys "\" in *\$'\\n'*) echo two rows;; esac" "exit") pause1 \
    $(keys "clear" "run /arcane/linux/bin/bash term.sh colours") pause3 \
    shot:term-colours spc pause1 $(keys "run /arcane/linux/bin/bash term.sh ask") pause6 \
    $(keys "run /arcane/linux/usr/bin/vim -S mouse.vim sixty.txt") pause8 $(mouse 400,200 click) $(keys ":.w! clicked.txt" ":q") pause1 $(keys "cat clicked.txt" "run /arcane/linux/usr/bin/less sixty.txt") pause3 \
    shot:term-top mon:mouse_move:0:0:-1 pause1 shot:term-wheel q pause1 \
    $(keys "run /arcane/linux/bin/bash term.sh resized") pause3 $(mouse 1174,270 click) pause3
  # Two rows of the boot log, pasted into bash: marked, so not run.
  if tr -d '\r' < build/terminal-desktop.serial | grep -qx "two rows"; then echo "PASS [terminal-desktop] pasted as one text"
  else echo "FAIL [terminal-desktop] pasted rows were not one text"; ok=0; fi
  # The row of blocks: true colour in two spellings, one of the 256, a green
  # of the 16; the letters over it are on their own rows.
  for spot in "340 123456" "404 abcdef" "468 ff8700" "532 20aa40"; do pixel term-colours ${spot% *} 118 "${spot#* }"; done
  # A frame, a red block in it; inverse; the bar that is the cursor.
  pixel term-colours 340 132 e6e6e6
  pixel term-colours 324 150 aa2020
  pixel term-colours 397 215 e6e6e6
  pixel term-colours 346 246 ffffff
  # Greek and Cyrillic letters are drawn, each its own way.
  if python3 -c '
import sys
from PIL import Image
row = Image.open("build/term-colours.ppm").convert("L").crop((313, 189, 313 + 8 * 20, 205))
text = "Αλφα Ωμέγα Привет Ёж"
seen = {c: row.crop((8 * i, 0, 8 * i + 8, 16)).tobytes() for i, c in enumerate(text)}
sys.exit(0 if len(set(seen.values())) == len(set(text)) else 1)'
  then echo "PASS [term-colours] Greek and Cyrillic letters"
  else echo "FAIL [term-colours] Greek and Cyrillic letters look alike"; ok=0; fi
  # The wheel moves less, that never asked for the mouse.
  same_box term-top term-wheel 313 93 300 160 not
  for line in "device $'\\E[?62;22c'" "place $'\\E[3;7R'" "size $'\\E[8;25;80t'" "paste $'\\E[?2004;2\$y'" "sync $'\\E[?2026;2\$y'" "clipboard ''" "43 156"; do serial_has terminal-desktop "$line"; done
  serial_lacks terminal-desktop "^behind heard it"
  if tr -d '\r' < build/terminal-desktop.serial | grep -A1 "^jsh> cat clicked.txt" | grep -qx "line 7 of sixty"; then echo "PASS [terminal-desktop] a click moved vim's cursor"
  else echo "FAIL [terminal-desktop] a click did not move vim's cursor"; ok=0; fi
else
  echo "SKIP [terminal] no Alpine packages (offline?): vim, nano, less, htop, Python and tmux not tried"
fi
if grep -q "jinxed panic" build/terminal*.serial; then echo "FAIL [terminal] a panic"; ok=0; fi
rm -rf build/terminal-root build/terminal.img

# store: installed applications in the desktop, from the same repository
# (tests/net/flat/window.c is one): found and installed in the window of
# store, started from the menu in the user's language, pinned, not removed
# while it runs, given files by files; the next day updated, but for what
# asks for more, then removed, from the menu and the taskbar too.
t=jinxed/src/x509/testdata
for c in leaf inter; do openssl x509 -inform der -in "$t/$c.der"; done > build/store-chain.pem
p_store=$(free_port)
rm -rf build/store-root && cp -r build/root build/store-root
cp "$t/root.pem" build/store-root/arcane/system/certs.pem
sed "s/PORT/$p_store/" tests/net/flat/test.flatpakrepo > build/store-root/arcane/system/flathub.flatpakrepo
printf 'region 1\nlanguage french\nkeyboard us\ntimezone UTC\n' > build/store-root/arcane/system/region.txt
echo paper > "build/store-root/arcane/home/my paper.pdf"
echo words > build/store-root/arcane/home/plain.txt
# A word of its .desktop file that names a file of the user stays a word.
echo secret > "build/store-root/arcane/home/two words"
jfs/target/release/mkjfs --free 40 build/store.img build/store-root >/dev/null
python3 tests/net/flat/server.py "$p_store" build/store-chain.pem "$t/leaf.key" >/dev/null 2>&1 &
store_server=$!
# The menu, store in it; Hello's page, Install; Bonjour in the menu, pinned
# from its button; Remove, twice. files: the paper opens in it, the text when
# asked.
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_TIMEOUT=240 BOOT_DISK=build/store.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img store $(mouse \
  40,780 click 450,430 click pause6 shot:store-list 300,285 click pause1 880,225 click pause15 shot:store-in \
  40,780 click pause1 shot:store-menu 450,590 click pause5 378,782 rclick 440,708 click pause1 shot:store-window \
  880,400 click 880,225 click 880,225 click pause4 340,782 click pause1 453,167 click pause1 \
  150,782 click pause4 m y ret pause5 150,782 click p l a ctrl-o ret pause5 112,782 click) \
  $(keys "cat /arcane/system/taskbar.txt" "run flat install org.jiro.Greedy") pause8
kill "$store_server" 2>/dev/null; wait "$store_server" 2>/dev/null
python3 tests/net/flat/server.py "$p_store" build/store-chain.pem "$t/leaf.key" newer >/dev/null 2>&1 &
store_server=$!
# Update all; Bonjour from the taskbar; Hello's page, Remove twice; the menu.
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_TIMEOUT=240 BOOT_DISK=build/store.img BOOT_EXTRA="-nic user,model=e1000" boot build/arcane.img store-next $(mouse \
  shot:store-pinned 40,780 click 450,430 click pause8 882,172 click pause12 shot:store-updated 112,782 click 640,400) \
  $(keys "ls /arcane/menu" "run flat update") pause4 $(mouse 340,782 click pause5 453,167 click pause1 \
  378,782 click pause1 300,285 click pause1 880,225 click 880,225 click pause6 shot:store-gone 112,782 click 640,400) \
  $(keys "echo left:" "ls /arcane/menu" "ls /arcane/flat/app" "cat /arcane/system/taskbar.txt") pause1 $(mouse 40,780 click pause1 shot:store-end)
kill "$store_server" 2>/dev/null
for line in "window: LANG=fr_FR.UTF-8 [--menu] [two words]" "window: bonjour" "window: plateforme" "window: closed" \
  "[--menu] [two words] [/arcane/home/my paper.pdf]" "[--menu] [two words] [/arcane/home/plain.txt]" \
  "pinned jyu files paint edit browser settings org.jiro.Hello" "app/org.jiro.Greedy/x86_64/stable : installé"; do serial_has store "$line"; done
for line in "org.jiro.Greedy: sa nouvelle version veut aussi lire, modifier et supprimer tous vos fichiers : installez-la à nouveau pour accepter" \
  "app/org.jiro.Hello/x86_64/stable : à jour" "window: shown"; do serial_has store-next "$line"; done
# The picture: in the list, in the menu, on the taskbar; its window.
for at in "store-list 237 288" "store-menu 425 590" "store-window 340 782" "store-window 345 250" "store-pinned 340 782"; do
  # shellcheck disable=SC2086
  pixel $at 2a6fb0
done
for at in "store-end 425 590" "store-end 340 782"; do
  # shellcheck disable=SC2086
  pixel $at 2a6fb0 not
done
# What it was in the menu goes with its new version, all of it when removed.
if grep -q "^org.jiro.Greedy  org.jiro.Hello$" build/store-next.serial; then echo "PASS [store-next] an old entry went"
else echo "FAIL [store-next] the menu's folder after the update"; ok=0; fi
if sed '1,/^left:/d' build/store-next.serial | grep -q "Hello"; then echo "FAIL [store-next] something is left of what was removed"; ok=0
else echo "PASS [store-next] nothing left of what was removed"; fi
if grep -q "jinxed panic\|^panic:" build/store.serial build/store-next.serial; then echo "FAIL [store] unexpected panic"; ok=0; fi

# notify: notifications: jsh's, a Linux program's by D-Bus on the bus every
# one has (tests/linux/desktop.c: its button pressed; one that sends without
# end is held back; one whose messages are bad, and that asks for files: its
# window comes in front once, then a toast tells of it), jinxed's own (a screenshot, a stick plugged in, a disk
# nearly full); the list behind the bell, and do not disturb. The same
# program kept apart: the portal's notifications, the screen kept on, the
# trash, a secret, a picture of the screen, two files at once and one to open.
tools/build-linux-tests.sh build/linux-tests >/dev/null
rm -rf build/notify-root && cp -r build/root build/notify-root
nr=build/notify-root/arcane
cp build/linux-tests/desktop "$nr/home/desktop.elf"
nasm -f bin -i tests/hostile/ -o "$nr/system/programs/shot.jx" tests/hostile/shot.asm
c=$(printf '%064d' 0); v=${c:0:12}
for at in app/org.jiro.Desktop runtime/org.jiro.Platform/25.08; do
  mkdir -p "$nr/flat/$at/$v/files/bin" && printf '%s 1' "$c" > "$nr/flat/$at/active"
done
printf '[Application]\nname=org.jiro.Desktop\nruntime=org.jiro.Platform/x86_64/25.08\ncommand=desktop\n[Context]\nfilesystems=xdg-documents\n' \
  > "$nr/flat/app/org.jiro.Desktop/$v/metadata"
printf '[Runtime]\nname=org.jiro.Platform\n' > "$nr/flat/runtime/org.jiro.Platform/25.08/$v/metadata"
cp build/linux-tests/desktop "$nr/flat/app/org.jiro.Desktop/$v/files/bin/desktop"
mkdir -p "$nr/home/documents"
for f in documents/old documents/given zz1 zz2; do echo "$f text" > "$nr/home/$f.txt"; done
rm -f build/notify-disk.img
jfs/target/release/mkjfs --free 24 build/notify-disk.img build/notify-root >/dev/null
cp build/notify-disk.img build/notify-apart.img
press="mon:mouse_button:1 mon:mouse_button:0 pause1"
# (the bell is at 1159,781; its list has "do not disturb" at 838,746)
# shellcheck disable=SC2046,SC2086
BOOT_VGA=std BOOT_WAIT=2 BOOT_TIMEOUT=240 BOOT_DISK=build/notify-disk.img boot build/arcane.img notify shot:n-before \
  $(keys "notify \"Hello there\" from jsh") pause1 shot:n-toast pause7 shot:n-after \
  $(keys "run desktop.elf notify") pause3 shot:n-buttons $(mouse 1190,733 click) pause1 \
  $(keys "run desktop.elf flood") pause9 print pause2 shot:n-shot \
  mon:mouse_move:-31:48 $press shot:n-list mon:mouse_move:-160:-17 mon:mouse_move:-161:-18 $press mon:mouse_move:161:18 mon:mouse_move:160:17 $press shot:n-quiet \
  $(keys "notify hidden" "notify -u fire") pause1 shot:n-urgent $(keys "cat /arcane/system/taskbar.txt" "notify") pause30 $(keys "tasks") pause1
# On a text screen, a line.
# shellcheck disable=SC2046
boot build/arcane.img notify-text $(keys "notify hello there")
screen_has notify-text "jsh: hello"
# Escape is for the window in front: the first question's, then the one the
# toast's button brings.
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/notify-disk.img boot build/arcane.img notify-ask \
  $(keys "run desktop.elf ask") pause9 shot:n-first esc pause3 shot:n-behind $(mouse 1100,733 click) pause2 shot:n-look esc pause2 $(keys "run shot")
for line in "desktop: bad ones ended" "desktop: no 1" "notification: arcane: a program asks: open a file" "desktop: no 2" "no picture for it"; do
  serial_has notify-ask "$line"
done
# A stick, and a disk with no room.
rm -f build/notify-full.img && head -c 8M /dev/urandom > "$nr/home/big.bin"
jfs/target/release/mkjfs --free 0 build/notify-full.img build/notify-root >/dev/null
python3 tools/sparse.py unpack jinxed/src/fat/fixtures/fat32.sparse build/stick.img
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/notify-full.img BOOT_EXTRA="-device qemu-xhci,id=xhci -drive if=none,id=stick,format=raw,file=build/stick.img" \
  boot build/arcane.img notify-full pause3 mon:device_add:usb-storage,bus=xhci.0,port=1,drive=stick,id=s1 pause3 $(mouse 1120,733 click) pause3
# The windows of the second question on come behind: a click brings them.
# shellcheck disable=SC2046,SC2086
BOOT_VGA=std BOOT_WAIT=3 BOOT_TIMEOUT=180 BOOT_DISK=build/notify-apart.img boot build/arcane.img notify-apart \
  $(keys "run flat run desktop") pause3 shot:n-portal $(mouse 1100,730 click pause3 shot:n-ask tab ret pause3 230,560 click) \
  pgdn pgdn spc up spc pause1 shot:n-marked ret pause3 $press shot:n-open tab ret pause3 shot:n-edit
for line in "notification: jsh: Hello there" "notification: tester: A question" "desktop: pressed no" "desktop: closed 2" \
  "desktop: flood held back" "notification: arcane: screenshot saved" "notification: jsh: hidden" "notifications quiet" "usage: notify"; do
  serial_has notify "$line"
done
if grep -q "^notification: tester: again" build/notify.serial && [ "$(grep -c "^notification: tester: again" build/notify.serial)" -lt 30 ]; then echo "PASS [notify] a flood is held back"
else echo "FAIL [notify] a flood is not held back"; ok=0; fi
# Nobody is on the bus any more: what answered there ended, without a word.
if grep -q "desk  \|desk done" build/notify.serial; then echo "FAIL [notify] the bus's program stays, or says it ends"; ok=0
else echo "PASS [notify] the bus's program came and went"; fi
serial_has notify-full "notification: arcane: the disk is nearly full"
serial_has notify-full "notification: arcane: USB stick plugged in"
for line in "notification: org.jiro.Desktop: From the portal" "desktop: action" "desktop: portal" "desktop: picture" \
  "desktop: file file:///arcane/home/zz1.txt" "desktop: file file:///arcane/home/zz2.txt" "desktop: ok"; do
  serial_has notify-apart "$line"
done
if grep -q "jinxed panic\|^panic:\|desktop: failed" build/notify*.serial; then echo "FAIL [notify] a panic, or a check"; ok=0; fi
# A toast comes in its corner, goes, and leaves the rest as it was.
same_box n-before n-toast 968 660 300 96 not
same_box n-before n-after 968 400 300 356
same_box n-before n-toast 0 660 960 80
# Do not disturb: "fire" alone, though the list was open.
pixel n-list 1000 600 161020
same_box n-before n-quiet 968 400 300 356
same_box n-before n-urgent 968 400 300 250
same_box n-before n-urgent 968 660 300 96 not

# languages: French chosen in settings is seen at once: the window, the menu,
# the date, the program already open and what jsh says; the commands and the
# log stay the same, and Linux programs are told. It is there after a restart.
rm -rf build/lang-root && cp -r build/root build/lang-root
musl-gcc -O2 -o build/lang-root/arcane/system/programs/lang-musl tests/linux/lang.c
musl-gcc -O2 -static-pie -o build/lang-root/arcane/system/programs/lang-static tests/linux/lang.c
# The one file glibc's localedef keeps its locales in: its head and the names.
python3 -c '
import struct, sys
names = b"de_DE.utf8\0fr_FR.utf8\0"
sys.stdout.buffer.write(struct.pack("<14I", 0xde020109, 0, 56, 2, 1, 68, len(names), 100, *[0] * 6) + bytes(12) + names)' > build/lang-root/arcane/home/locales
rm -f build/lang-disk.img
jfs/target/release/mkjfs build/lang-disk.img build/lang-root >/dev/null
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/lang-disk.img boot build/arcane.img languages \
  $(keys "cat nothing" "run lang-musl") pause1 $(mouse 40,780 click pause1 shot:l-menu-en 100,430 click pause4 640,200 shot:l-files \
    302,782 click pause1 240,409 click pause1 shot:l-english 844,245 click pause4 shot:l-french \
    40,780 click pause1 shot:l-menu 40,780 click pause1 1078,82 click pause1 shot:l-files-fr)
serial_has languages "cat: not found: nothing"
serial_has languages "LANG=C.UTF-8 LANGUAGE=-"
serial_has languages "settings: region"
same_box l-english l-french 200 240 190 400 not
same_box l-english l-french 1150 775 120 20 not
same_box l-menu-en l-menu 200 420 160 180 not
same_box l-files l-files-fr 200 200 160 240 not
same_box l-files l-files-fr 1006 155 138 26 not
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_WAIT=2 BOOT_DISK=build/lang-disk.img boot build/arcane.img languages2 \
  $(keys "cat nothing" "help" "run lang-musl" "run lang-static" "cat /arcane/system/region.txt" \
    "mkdir -p /arcane/linux/usr/lib/locale" "cp locales /arcane/linux/usr/lib/locale/locale-archive" "run lang-static")
serial_has languages2 "cat : introuvable : nothing"
serial_has languages2 "commandes :"
serial_has languages2 "LANG=fr_FR.UTF-8 LANGUAGE=fr"
serial_has languages2 "LANG=C.UTF-8 LANGUAGE=fr"
if [ "$(grep -c "LANG=fr_FR.UTF-8 LANGUAGE=fr" build/languages2.serial)" = 2 ]; then echo "PASS [languages2] a locale in locale-archive is seen"
else echo "FAIL [languages2] a locale in locale-archive is not seen"; ok=0; fi
serial_has languages2 "language french"
serial_has languages2 "jyu: ready - type help"
# French chosen in the installer, which is then closed: the live desktop's
# programs speak it too.
# shellcheck disable=SC2046
BOOT_EFI=fat BOOT_VGA=std BOOT_WAIT=2 boot build/arcane.img languages-live right pause1 shot:l-installer $(mouse 1008,163 click pause1 150,782 click pause3 shot:l-live 112,782 click) \
  pause1 $(keys "cat /arcane/system/region.txt" "run flat")
serial_has languages-live "installer: closed"
serial_has languages-live "language french"
serial_has languages-live "usage : run flat find TEXTE"
same_box l-live l-files-fr 200 200 160 240
for s in languages languages2 languages-live; do
  if grep -q "jinxed panic\|panic:" "build/$s.serial" 2>/dev/null; then echo "FAIL [$s] unexpected panic"; ok=0; fi
done

# cpus: four CPUs, which QEMU runs on as many threads. Programs run on all of
# them at once (how much faster is told, not judged: the host may be busy);
# memory, threads, programs, signals and futexes under load; a hostile
# program; the Linux programs with threads of the other parts; a sleep; fork
# bombs while the host gives them one CPU;
# and a start and an end with several CPUs, by UEFI too.
smp="-smp 4 -accel tcg,thread=multi"
rm -rf build/cpus-root && cp -r build/root build/cpus-root && mkdir -p build/cpus-root/arcane/home/linux
for p in cpus threads procs share attack attack2 attack3 signals kill hello sleeper; do
  musl-gcc -static-pie -O2 -Wall -pthread -o "build/cpus-root/arcane/home/linux/$p" "tests/linux/$p.c"
done
rm -f build/cpus-disk.img
jfs/target/release/mkjfs --free 40 build/cpus-disk.img build/cpus-root >/dev/null
# shellcheck disable=SC2046
BOOT_TIMEOUT=400 BOOT_UNTIL=100 BOOT_EXTRA="-m 1G $smp" BOOT_WAIT=5 BOOT_DISK=build/cpus-disk.img boot build/arcane.img cpus \
  $(keys "jfetch" "cd linux" "run cpus speed") until:cpus%:speed:ok $(keys "run cpus stress 15") until:cpus%:stress:ok \
  $(keys "run cpus hostile 15") until:cpus%:hostile:ok pause1 $(keys "tasks" "run ./hello after") pause2
for line in "cpu: 4 of 4 run" "4 x " "cpus: 4 of 4 online" "on CPUs 0xf" "CPUs used at once" "cpus: speed ok" "cpus: stress ok" "cpus: hostile ok" "argv[1]=after"; do serial_has cpus "$line"; done
serial_lacks cpus "cpus: wrong"
grep -a "times one" build/cpus.serial
# shellcheck disable=SC2046
BOOT_TIMEOUT=400 BOOT_UNTIL=100 BOOT_EXTRA="-m 1G $smp" BOOT_WAIT=5 BOOT_DISK=build/cpus-disk.img boot build/arcane.img cpus-linux \
  $(keys "cd linux" "run threads") until:threads%:ok $(keys "run procs") until:procs%:ok $(keys "run share") until:share%:ok $(keys "run signals") until:signals%:ok \
  $(keys "run kill") until:kill%:ok $(keys "run procs bomb") pause6 $(keys "run attack2 tls" "run attack2 killparent") until:goes:on pause2 \
  $(keys "run attack2 unmapwrite") until:unmapwrite:ok pause1 $(keys "run attack2 threadcrash") pause2 $(keys "run attack2 pollmem") until:pollmem:ok pause1 $(keys "run attack hole" "run attack tables") until:tables:ok pause1 $(keys "tasks")
for line in "threads: ok (8 threads, total 160000)" "procs: ok (sum 1001000)" "share: ok" "signals: ok" "kill: ok" "procs: fork refused after" \
  "attack2: unmapwrite ok" "attack2: pollmem ok" "attack: hole ok" "attack: tables ok"; do serial_has cpus-linux "$line"; done
serial_lacks cpus-linux "threads: wrong"
# shellcheck disable=SC2046
BOOT_TIMEOUT=300 BOOT_UNTIL=100 BOOT_EXTRA="$smp" BOOT_WAIT=3 BOOT_DISK=build/cpus-disk.img boot build/arcane.img cpus-sleep \
  $(keys "cd linux" "go sleeper" "go cpus stress 5") until:sleeper:started $(keys "suspend") $(wake) until:ok,:for until:cpus%:stress:ok $(keys "run cpus speed") until:cpus%:speed:ok \
  $(keys "suspend") pause6 $(wake) pause2 $(keys "run cpus stress 4") pause2 until:awake:again pause9
serial_has cpus-sleep "suspend: awake after"
serial_has cpus-sleep "on CPUs 0xf"
serial_has cpus-sleep "sleeper: ok, for"
n=$(grep -c "suspend: awake after" build/cpus-sleep.serial)
if [ "$n" = 2 ]; then echo "PASS [cpus-sleep] slept twice"; else echo "FAIL [cpus-sleep] slept $n times, expected 2"; ok=0; fi
serial_lacks cpus-sleep "did not come back\|cpus: wrong"
# Four CPUs that share one of the host's: who has jinxed's lock, or should get
# it, does not run most of the time. And with a counter that does not say it
# is steady, the timer tells the time.
# shellcheck disable=SC2046
(taskset -pc "$(($(nproc) - 1))" $BASHPID >/dev/null; BOOT_TIMEOUT=500 BOOT_UNTIL=400 BOOT_EXTRA="-m 1G $smp -cpu max,-hypervisor" BOOT_WAIT=15 BOOT_DISK=build/cpus-disk.img boot build/arcane.img cpus-busy \
  $(keys "cd linux" "run cpus storm 60") until:storm:ok pause10 $(keys "tasks") pause5)
serial_has cpus-busy "cpus: storm ok"
serial_has cpus-busy "not steady: the timer tells the time"
serial_lacks cpus-busy "cpus: wrong"
# shellcheck disable=SC2046
BOOT_EFI=fat BOOT_VGA=std BOOT_TIMEOUT=120 BOOT_EXTRA="$smp" boot build/arcane.img cpus-off $(mouse 1008,163 click pause1 40,780 click 326,738 click pause4)
serial_has cpus-off "cpu: 4 of 4 run"
serial_has cpus-off "power: off, by ACPI"
serial_lacks cpus-off "by the emulators"
for s in cpus cpus-linux cpus-sleep cpus-busy cpus-off; do
  if grep -q "jinxed panic\|^stall:" "build/$s.serial" 2>/dev/null; then echo "FAIL [$s] unexpected panic or stall"; ok=0; fi
done

# suspend: suspend to RAM and back, for real: QEMU powers all but the memory
# off, and its monitor wakes it. A pc: IDE, e1000, PS/2, the text screen, a
# Linux program that runs through it.
rm -rf build/suspend-root && cp -r build/root build/suspend-root
musl-gcc -static-pie -O2 -Wall -o build/suspend-root/arcane/home/sleeper tests/linux/sleeper.c
rm -f build/suspend-disk.img
jfs/target/release/mkjfs build/suspend-disk.img build/suspend-root >/dev/null
cp build/suspend-disk.img build/suspend-pc.img
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_DISK=build/suspend-pc.img boot build/arcane.img suspend-pc \
  $(keys "write before.txt kept" "run ping 10.0.2.2" "go sleeper") until:sleeper:started $(keys "suspend") vga:suspend-pc-before $(wake) until:ok,:for pause2 \
  $(keys "clear" "cat before.txt" "write after.txt new" "cat after.txt" "run ping 10.0.2.2") pause8
serial_has suspend-pc "suspend: awake after"
serial_has suspend-pc "sleeper: ok, for"
screen_has suspend-pc "kept"
screen_has suspend-pc "new"
screen_has suspend-pc "4 of 4 answered"
# q35, the desktop, an account: AHCI (the files), HD Audio, virtio-net, a USB
# keyboard and stick (which has another name then); the menu's suspend, and
# the login over the desktop once awake.
rm -rf build/suspend-root2 && cp -r build/root build/suspend-root2
python3 -c '
import hashlib, sys
salt = bytes(range(16))
h = hashlib.pbkdf2_hmac("sha256", b"arcane-test", salt, 200000).hex()
open(sys.argv[1], "w").write(f"arcane account 1\nname ari\nrounds 200000\nsalt {salt.hex()}\nhash {h}\n")' \
  build/suspend-root2/arcane/system/account.txt
rm -f build/suspend-q35.img
jfs/target/release/mkjfs build/suspend-q35.img build/suspend-root2 >/dev/null
python3 tools/sparse.py unpack jinxed/src/fat/fixtures/fat32.sparse build/suspend-stick.img
rm -f build/suspend-*.ppm
# shellcheck disable=SC2046
BOOT_TIMEOUT=240 BOOT_VGA=std BOOT_SOUND=build/suspend.wav BOOT_SOUND_CARD=hda BOOT_DISK=build/suspend-q35.img \
  BOOT_EXTRA="-machine q35 -nic user,model=virtio-net-pci -device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0,port=2 -drive if=none,id=stick,format=raw,file=build/suspend-stick.img -device usb-storage,bus=xhci.0,port=1,drive=stick,id=s1" \
  boot build/arcane.img suspend-q35 $(keys "arcane-test") pause4 \
  $(keys "run beep 440 500" "cat /arcane/usb/usb0/hello.txt" "write /arcane/usb/usb0/one.txt before" "write one.txt before" "run ping 10.0.2.2") until:4:of:4:answered pause2 \
  $(mouse 40,780 click shot:suspend-q35-menu 100,738 click) $(wake) pause4 shot:suspend-q35-login $(keys "arcane-test") pause4 \
  $(keys "run beep 660 500" "cat /arcane/usb/usb1/one.txt" "write two.txt after" "cat one.txt two.txt" "run ping 10.0.2.2") pause8 shot:suspend-q35-after
serial_has suspend-q35 "suspend: awake after"
serial_has suspend-q35 "login: locked"
serial_has suspend-q35 "usb: usb0 is FAT32, in /arcane/usb/usb1"
pixel suspend-q35-login 830 230 261c38
if python3 tools/check-sound.py build/suspend.wav 440:400-600 660:400-600 > build/suspend.check; then cat build/suspend.check
else cat build/suspend.check; ok=0; fi

# In text mode jyu asks for the password.
# shellcheck disable=SC2046
BOOT_TIMEOUT=120 BOOT_DISK=build/suspend-q35.img boot build/arcane.img suspend-text $(keys "arcane-test") pause3 $(keys "suspend") $(wake) $(keys "help") pause4 $(keys "arcane-test") pause4 $(keys "cat one.txt")
serial_has suspend-text "awake again after"
serial_has suspend-text "jsh> cat one.txt"
if grep -q "jsh> help" build/suspend-text.serial; then echo "FAIL [suspend-text] jsh ran a line behind the lock"; ok=0; fi
# NVMe, virtio's keyboard, e1000e: two sleeps, and in the second the power is
# cut. The next start finds the files, all readable. The disk of a virtual
# machine (virtio-blk) that is written to while arcane sleeps, as another PC
# could: arcane does not write over that.
cp build/suspend-disk.img build/suspend-nvme.img
# shellcheck disable=SC2046
BOOT_TIMEOUT=150 BOOT_DISK=none BOOT_EXTRA="-machine q35,i8042=off -device virtio-keyboard-pci -nic user,model=e1000e $(nvme_disk build/suspend-nvme.img)" \
  boot build/arcane.img suspend-nvme $(keys "write one.txt before" "suspend") $(wake) $(keys "write two.txt after" "run ping 10.0.2.2") pause5 $(keys "write three.txt last" "suspend") pause6
# shellcheck disable=SC2046
BOOT_MENU="down down down ret" BOOT_DISK=none BOOT_EXTRA="-machine q35 $(nvme_disk build/suspend-nvme.img)" boot build/arcane.img suspend-cut $(keys "clear" "cat one.txt two.txt three.txt")
serial_has suspend-nvme "awake again after"
serial_has suspend-nvme "4 of 4 answered"
if [ "$(grep -c "suspend: asleep" build/suspend-nvme.serial)" = 2 ] && [ "$(grep -c "suspend: awake" build/suspend-nvme.serial)" = 1 ]; then echo "PASS [suspend-nvme] the power was cut while it slept"
else echo "FAIL [suspend-nvme] it was not asleep when the power was cut"; ok=0; fi
serial_has suspend-cut "all readable"
for t in before after last; do screen_has suspend-cut "$t"; done
cp build/suspend-disk.img build/suspend-changed.img
rm -f build/suspend-changed.serial
{ for _ in $(seq 900); do grep -q "suspend: asleep" build/suspend-changed.serial 2>/dev/null && break; sleep 0.1; done
  sleep 3; printf x | dd of=build/suspend-changed.img bs=1 seek=$((512 * 300 + 500)) conv=notrunc 2>/dev/null; cp build/suspend-changed.img build/suspend-changed2.img; } &
# shellcheck disable=SC2046
BOOT_DISK=none BOOT_EXTRA="-drive if=none,id=vd,format=raw,file=build/suspend-changed.img -device virtio-blk-pci,drive=vd" \
  boot build/arcane.img suspend-changed $(keys "suspend") until:asleep pause5 $(wake) pause2 $(keys "write lost.txt x" "ls /arcane/home")
wait
serial_has suspend-changed "suspend: the disk of the files is not there, or not as it was"
serial_has suspend-changed "disk error"
if cmp -s build/suspend-changed.img build/suspend-changed2.img; then echo "PASS [suspend-changed] nothing written over it"
else echo "FAIL [suspend-changed] arcane wrote to a disk that was changed"; ok=0; fi
# The other disk controllers and network cards, two by two.
while read -r name card opts; do
  cp build/suspend-disk.img build/suspend-kind.img
  # A card's size is a power of two.
  [ "$name" = sd ] && truncate -s 64M build/suspend-kind.img
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=100 BOOT_DISK=none BOOT_EXTRA="-nic user,model=$card -drive if=none,id=dk,format=raw,file=build/suspend-kind.img $opts" \
    boot build/arcane.img "suspend-kind-$name" $(keys "write one.txt before" "suspend") $(wake) \
    $(keys "write two.txt after" "cat one.txt two.txt" "run ping 10.0.2.2") until:4:of:4:answered </dev/null
  if [ "$(grep -c "^before\|^after\|^suspend: awake after\|^4 of 4" "build/suspend-kind-$name.serial")" = 4 ]; then echo "PASS [suspend-kind-$name] files and network, with $card"
  else echo "FAIL [suspend-kind-$name] files or network missing, with $card"; ok=0; fi
done <<'KINDS'
virtio-scsi igb -device virtio-scsi-pci -device scsi-hd,drive=dk
pvscsi vmxnet3 -device pvscsi -device scsi-hd,drive=dk
mptsas rtl8139 -device mptsas1068 -device scsi-hd,drive=dk
megasas pcnet -device megasas -device scsi-hd,drive=dk
sd i82559er -device sdhci-pci -device sd-card,drive=dk
xhci tulip -device qemu-xhci -device usb-storage,drive=dk
ehci ne2k_pci -device usb-ehci,id=e -device usb-storage,bus=e.0,drive=dk
KINDS
# No UEFI here: OVMF's way back runs 16-bit code above 64 KiB, which QEMU's
# own CPU (TCG) gets wrong before arcane is reached; with KVM it would do.
# A machine without suspend to RAM: its screen goes off, until a key. One
# whose chipset does nothing when told to sleep (tests/acpi/refuses.asl): it
# says so, and all works.
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_EXTRA="-global PIIX4_PM.disable_s3=1" boot build/arcane.img suspend-none $(keys "suspend") pause2 shot:suspend-none-off a pause2 shot:suspend-none-on \
  $(mouse 302,782 click pause1 290,473 click pause1 shot:suspend-none-page 840,238 click pause1 shot:suspend-none-lid 112,782 click) backspace $(keys "clear" "cat /arcane/system/power.txt") pause1
serial_has suspend-none "no S3: only the screen goes off"
pixel suspend-none-off 312 70 000000
pixel suspend-none-on 312 70 48b4dc
# The settings' choice for the lid is kept in power.txt.
same_box suspend-none-page suspend-none-lid 554 224 300 28 not
serial_has suspend-none "lid lock"
# shellcheck disable=SC2046
BOOT_TIMEOUT=120 BOOT_EXTRA="-global PIIX4_PM.disable_s3=1 -acpitable file=jinxed/src/acpi/fixtures/refuses.aml" \
  boot build/arcane.img suspend-refused $(keys "suspend") until:did:not:go pause4 $(keys "clear" "write a.txt still-here" "cat a.txt" "run ping 10.0.2.2") pause5
serial_has suspend-refused "suspend: the machine did not go to sleep"
screen_has suspend-refused "still-here"
screen_has suspend-refused "4 of 4 answered"
# The lid (tests/acpi/qemu.asl), then nobody at the keys for a minute on
# battery, then the power button, each as its line in power.txt says. The
# first with a program in the foreground.
rm -rf build/suspend-root2 && cp -r build/suspend-root build/suspend-root2
printf 'lid suspend\nbutton suspend\nbattery 1\nmains never\n' > build/suspend-root2/arcane/system/power.txt
rm -f build/suspend-own.img
jfs/target/release/mkjfs build/suspend-own.img build/suspend-root2 >/dev/null
# shellcheck disable=SC2046
BOOT_VGA=std BOOT_TIMEOUT=300 BOOT_DISK=build/suspend-own.img BOOT_EXTRA="-acpitable file=jinxed/src/acpi/fixtures/qemu.aml" \
  boot build/arcane.img suspend-own $(keys "run sleeper") until:sleeper:started "mon:o:/1b:0x70:0x51;o:/1b:0x71:1" $(wake) "mon:o:/1b:0x70:0x51;o:/1b:0x71:0" pause4 \
  mon:o:/1b:0xb3:0x2a pause85 mon:system_wakeup pause5 mon:system_powerdown pause6 mon:system_wakeup pause5 $(keys "where")
serial_has suspend-own "power: lid closed"
serial_has suspend-own "sleeper: ok, for"
serial_has suspend-own "power: the button"
serial_has suspend-own "jsh> where"
n=$(grep -c "^suspend: awake after" build/suspend-own.serial)
if [ "$n" = 3 ]; then echo "PASS [suspend-own] slept three times"; else echo "FAIL [suspend-own] slept $n times, expected 3"; ok=0; fi
if grep -q "jinxed panic" build/suspend*.serial; then echo "FAIL [suspend] unexpected panic"; ok=0; fi
rm -f build/suspend*.img

# wifi_start PROGRAM-OR-CHIP: the software adapter (tests/usb/wifi.py)
wifi_start() {
  mkdir -p build/usbdev && rm -f build/usbdev/wifi.sock
  python3 tests/usb/wifi.py build/usbdev "${1:-build/wifi/htc_9271.fw}" &
  usb_pid=$!
  for _ in $(seq 50); do [ -e build/usbdev/wifi.sock ] && break; sleep 0.1; done
  sleep 0.2
}
# air_has NAME TEXT: the software access points' log of boot NAME
air_has() { if grep -qF -- "$2" "build/$1.air"; then echo "PASS [$1] $2"; else echo "FAIL [$1] no '$2' in build/$1.air"; ok=0; fi; }
air_end() {
  kill "$usb_pid"; mv build/usbdev/wifi.log "build/$1.air"
  if grep WRONG "build/$1.air"; then echo "FAIL [$1] the adapter or an access point heard something wrong"; ok=0
  else echo "PASS [$1] nothing wrong was heard"; fi
  if grep -q "jinxed panic" "build/$1.serial"; then echo "FAIL [$1] unexpected panic"; ok=0; fi
}

# wifi: a USB Wi-Fi adapter and access points made of software
# (tests/usb/wifi.py, which has crypto of its own): a wrong password, WPA3,
# a hostile neighbour's frames, another access point of the same name, WPA2,
# hidden and open networks, the adapter pulled out. Then the same disk again:
# the network is joined by itself, after the cable. Then the settings, and an
# adapter without its program.
if [ -f build/wifi/htc_9271.fw ] && python3 tests/usb/wifi.py check; then
  wifi_card="-device qemu-xhci,id=x $(usb_redir wifi bus=x.0,port=1)"
  wifi_start
  cp build/arcane-disk.img build/wifi-disk.img
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=560 BOOT_DISK=build/wifi-disk.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi until:now:ath9k_htc \
    $(keys "wifi") pause5 $(keys "wifi" 'wifi join home "a wrong password"') until:the:password:is:wrong \
    $(keys 'wifi join home "battery staple"') until:gateway:10.9.0.1 $(keys "wifi" "net" "run ping 10.9.0.1" "run get http://10.9.0.1/big big.txt") until:saved:in:big.txt \
    usb:wifi=attack pause45 usb:wifi=faint:1 $(keys "wifi") pause12 $(keys "wifi") pause5 $(keys "run get http://10.9.0.1/ there.txt") pause1 \
    usb:wifi=mute:2 until:connection:was:lost pause6 $(keys 'wifi join "old house" "correct horse"') until:on:old:house pause4 \
    usb:wifi=attack pause45 usb:wifi=deauth pause6 $(keys "wifi hidden cellar \"correct horse\"") until:on:cellar pause3 \
    $(keys 'wifi join both "battery staple"') until:on:both pause3 $(keys "wifi join station") until:on:station pause3 \
    $(keys "run get http://10.9.0.1/ open.txt" "wifi forget station" "cat /arcane/system/wifi.txt" "history") pause1 usb:wifi=gone pause2 $(keys "wifi") usb:wifi=back pause12 $(keys "wifi")
  air_end wifi
  for line in "wifi: 0cf3:9271 works, 02:15:6d:01:02:03" "office" "wifi: home: the password is wrong" "wifi: on home (02:00:00:00:09:01, WPA3)" "network: ath9k_htc (wi-fi)" \
    "address: 10.9.0.77" "answer from 10.9.0.1 in " "320000 bytes saved in big.txt" "wifi: on home (02:00:00:00:09:02, WPA3)" "wifi: home: the connection was lost" \
    "wifi: on old house (02:00:00:00:09:03, WPA2)" "wifi: on cellar (" "wifi: on both (" "wifi: on station (02:00:00:00:09:06, unprotected)" "19 bytes saved in open.txt" \
    "forgotten: station" "cat: this file is private"; do
    serial_has wifi "$line"
  done
  serial_lacks wifi "battery staple\|correct horse\|wrong password"
  for line in "sae: busy, a token first" "sae: hash to element, with the token" "sae: another password" "sae: hunting and pecking" "attack: message 3 again" "sent away without protection: 1" \
    "after 6000 frames of nonsense: 1" "attack: done"; do
    air_has wifi "$line"
  done
  wifi_start
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=200 BOOT_DISK=build/wifi-disk.img BOOT_EXTRA="-nic user,id=box,model=e1000 $wifi_card" boot build/arcane.img wifi-known until:on:home pause3 $(keys "net") \
    mon:set_link:box:off until:gateway:10.9.0.1 $(keys "run ping 10.9.0.1") mon:set_link:box:on pause8 $(keys "net")
  air_end wifi-known
  for line in "wifi: on home (" "network: 10.0.2.15" "network: now ath9k_htc (wi-fi)" "answer from 10.9.0.1 in " "network: now e1000"; do serial_has wifi-known "$line"; done
  # After a suspend it joins again by itself.
  wifi_start
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=200 BOOT_DISK=build/wifi-disk.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi-sleep until:gateway:10.9.0.1 pause2 $(keys "suspend") $(wake) \
    until:awake:after pause15 $(keys "wifi" "run ping 10.9.0.1") pause6
  air_end wifi-sleep
  serial_has wifi-sleep "suspend: awake after"
  serial_has wifi-sleep "answer from 10.9.0.1 in "
  count wifi-sleep -ge "$(grep -c "wifi: on home (" build/wifi-sleep.serial)" 2 "times it joined"
  # The settings, in both looks: "old house" is chosen, its password typed.
  cp -r build/root build/wifi-root && rm -f build/wifi-root/arcane/system/appearance.txt
  jfs/target/release/mkjfs build/wifi-glass.img build/wifi-root >/dev/null
  cp build/arcane-disk.img build/wifi-classic.img
  for look in classic glass; do
    [ $look = glass ] && dock=785,755 || dock=302,782
    wifi_start
    # shellcheck disable=SC2046
    BOOT_VGA=std BOOT_TIMEOUT=200 BOOT_DISK=build/wifi-$look.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img "wifi-$look" until:now:ath9k_htc pause3 \
      $(mouse $dock click pause2 260,313 click pause6 shot:"wifi-$look-list" 700,293 click pause1) $(for k in $(keys "correct horse"); do [ "$k" = ret ] || echo "$k"; done) \
      pause1 shot:"wifi-$look-form" ret until:gateway:10.9.0.1 pause6 shot:"wifi-$look-on"
    air_end "wifi-$look"
    serial_has "wifi-$look" "wifi: on old house (02:00:00:00:09:03, WPA2)"
    serial_lacks "wifi-$look" "correct horse"
    same_box "wifi-$look-list" "wifi-$look-form" 560 460 400 120 not
    same_box "wifi-$look-form" "wifi-$look-on" 560 180 400 40 not
  done
  # Without its program, the adapter says which file is missing; a card
  # jinxed has no driver for is named, with its numbers.
  rm build/wifi-root/arcane/system/firmware/htc_9271.fw
  jfs/target/release/mkjfs build/wifi-glass.img build/wifi-root >/dev/null
  wifi_start
  # shellcheck disable=SC2046
  BOOT_VGA=std BOOT_DISK=build/wifi-glass.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi-none until:make-wifi.sh until:jyu%:ready pause4 $(mouse 785,755 click pause2 260,313 click pause2 shot:wifi-none-1) \
    usb:wifi=gone pause2 usb:wifi=ids:0bdab711 usb:wifi=back pause4 shot:wifi-none-2
  air_end wifi-none
  serial_has wifi-none "wifi: 0cf3:9271 needs /arcane/system/firmware/htc_9271.fw, which is not on the disk (tools/make-wifi.sh gets it)"
  serial_has wifi-none "0bda:b711"
  same_box wifi-none-1 wifi-none-2 560 180 500 200 not
  rm -rf build/wifi-root build/wifi-disk.img build/wifi-glass.img build/wifi-classic.img
else
  echo "SKIP [wifi] no program for the adapter (tools/make-wifi.sh), or no Python with cryptography"
fi

# wifi-intel: QEMU has none of Intel's Wi-Fi cards, but jinxed unpacks two of
# their files (feature iwl-files): each is Intel's own again.
if [ -d build/wifi-intel-packed ]; then
  IMG=build/arcane-iwl.img JINXED_FEATURES=iwl-files tools/build.sh >/dev/null || { echo "FAIL: iwl-files build"; exit 1; }
  boot build/arcane-iwl.img wifi-intel until:iwlwifi-8265-36.ucode
  for f in iwlwifi-3160-17.ucode iwlwifi-8265-36.ucode; do
    serial_has wifi-intel "iwl-files: $f, $(stat -c %s "build/wifi-intel/$f") bytes, $(sha256sum "build/wifi-intel/$f" | cut -d' ' -f1)"
  done
  rm -f build/arcane-iwl.img
else
  echo "SKIP [wifi-intel] no files for Intel's Wi-Fi"
fi

# wifi-realtek: Realtek's sticks, made of software too (tests/usb/rtwifi.py):
# the first with WPA3, a hostile neighbour, transfers that lie, a register
# that is refused, unplugged, WPA2, a suspend; the others join a network that
# is known by then. Then one without its program.
if [ -f build/wifi/rtl8188eufw.bin ] && python3 tests/usb/wifi.py check; then
  wifi_card="-device qemu-xhci,id=x $(usb_redir wifi bus=x.0,port=1)"
  wifi_start 8188eu
  cp build/arcane-disk.img build/wifi-rt.img
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=400 BOOT_DISK=build/wifi-rt.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi-8188eu until:now:rtl8188eu \
    $(keys 'wifi join home "battery staple"') until:gateway:10.9.0.1 $(keys "run get http://10.9.0.1/big big.txt") until:saved:in:big.txt \
    usb:wifi=fastest usb:wifi=attack pause45 usb:wifi=junk pause12 usb:wifi=stall until:it:does:not:answer pause20 \
    usb:wifi=gone pause2 usb:wifi=back pause20 $(keys 'wifi join "old house" "correct horse"') until:on:old:house pause3 \
    $(keys "suspend") $(wake) until:awake:after pause20 $(keys "wifi" "run ping 10.9.0.1") pause6
  air_end wifi-8188eu
  for line in "wifi: 0bda:8179 works, 02:15:6d:01:02:03" "wifi: on home (02:00:00:00:09:01, WPA3)" "network: now rtl8188eu (wi-fi)" "320000 bytes saved in big.txt" \
    "wifi: on old house (02:00:00:00:09:03, WPA2)" "answer from 10.9.0.1 in " "suspend: awake after"; do
    serial_has wifi-8188eu "$line"
  done
  count wifi-8188eu -ge "$(grep -c "wifi: on home (" build/wifi-8188eu.serial)" 3 "times it joined"
  serial_lacks wifi-8188eu "battery staple\|correct horse"
  for line in "attack: message 3 again" "after 6000 frames of nonsense: 1" "attack: done" "junk: it still answers" "the rate went up"; do air_has wifi-8188eu "$line"; done
  for chip in 8188cu:0bda:8176:rtl8192cu 8192cu:0bda:8178:rtl8192cu 8188fu:0bda:f179:rtl8188fu 8192eu:0bda:818b:rtl8192eu \
    8812au:0bda:8812:rtl8812a 8811au:0bda:a811:rtl8821a 8811cu:0bda:c811:rtl8821c 8812bu:0bda:b812:rtl8822b 8812cu:0bda:c812:rtl8822c; do
    IFS=: read -r name vendor product driver <<< "$chip"
    wifi_start "$name"
    # shellcheck disable=SC2046
    BOOT_TIMEOUT=200 BOOT_DISK=build/wifi-rt.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img "wifi-$name" "until:now:$driver" until:gateway:10.9.0.1 pause2 $(keys "wifi" "run ping 10.9.0.1" "run get http://10.9.0.1/big big.txt") until:saved:in:big.txt
    air_end "wifi-$name"
    serial_has "wifi-$name" "wifi: $vendor:$product works, 02:15:6d:01:02:03"
    serial_has "wifi-$name" "answer from 10.9.0.1 in "
    serial_has "wifi-$name" "320000 bytes saved in big.txt"
  done
  cp -r build/root build/wifi-root && rm build/wifi-root/arcane/system/firmware/rtl8188eufw.bin
  jfs/target/release/mkjfs build/wifi-rt.img build/wifi-root >/dev/null
  wifi_start 8188eu
  BOOT_DISK=build/wifi-rt.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi-rt-none until:make-wifi.sh pause4
  air_end wifi-rt-none
  serial_has wifi-rt-none "wifi: 0bda:8179 needs /arcane/system/firmware/rtl8188eufw.bin, which is not on the disk (tools/make-wifi.sh gets it)"
  rm -rf build/wifi-root build/wifi-rt.img
else
  echo "SKIP [wifi-realtek] no programs for the adapters (tools/make-wifi.sh), or no Python with cryptography"
fi

# wifi-mediatek: MediaTek's stick, made of software too (tests/usb/mtwifi.py):
# WPA3, a hostile neighbour, transfers that lie, a program that breaks down,
# WPA2 on 5 GHz, a hidden network, unplugged, a suspend; then the same chip of
# another maker, and one without its program.
if [ -f build/wifi-mediatek/WIFI_RAM_CODE_MT7961_1.bin ] && python3 tests/usb/wifi.py check; then
  wifi_card="-device qemu-xhci,id=x $(usb_redir wifi bus=x.0,port=1)"
  wifi_start 7961
  cp build/arcane-disk.img build/wifi-mt.img
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=500 BOOT_DISK=build/wifi-mt.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi-7961 until:now:mt7921 \
    $(keys 'wifi join home "battery staple"') until:gateway:10.9.0.1 $(keys "run get http://10.9.0.1/big big.txt") until:saved:in:big.txt \
    usb:wifi=fastest usb:wifi=attack pause45 usb:wifi=junk pause12 usb:wifi=breaks until:broke:down pause20 \
    $(keys 'wifi hidden cellar "correct horse"') until:on:cellar pause3 $(keys 'wifi join upstairs "correct horse"') until:on:upstairs pause3 \
    usb:wifi=gone pause2 usb:wifi=back pause20 $(keys "suspend") $(wake) until:awake:after pause20 $(keys "wifi" "run ping 10.9.0.1") pause6
  air_end wifi-7961
  for line in "wifi: 0e8d:7961 works, 02:15:6d:01:02:03" "wifi: on home (02:00:00:00:09:01, WPA3)" "network: now mt7921 (wi-fi)" "320000 bytes saved in big.txt" \
    "stopped: its program broke down (at \"the radio works\", chip 79610010, program 2024" "wifi: on cellar (" "wifi: on upstairs (02:00:00:00:09:08, WPA2)" "answer from 10.9.0.1 in " "suspend: awake after"; do
    serial_has wifi-7961 "$line"
  done
  count wifi-7961 -ge "$(grep -c "0e8d:7961 works" build/wifi-7961.serial)" 4 "times it started"
  serial_lacks wifi-7961 "battery staple\|correct horse"
  for line in "attack: message 3 again" "after 6000 frames of nonsense: 1" "attack: done" "junk: it still answers" "it chooses the rate"; do air_has wifi-7961 "$line"; done
  wifi_start a8000
  # shellcheck disable=SC2046
  BOOT_TIMEOUT=200 BOOT_DISK=build/wifi-mt.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi-a8000 until:gateway:10.9.0.1 pause2 $(keys "run ping 10.9.0.1") pause3
  air_end wifi-a8000
  serial_has wifi-a8000 "wifi: 0846:9060 works, 02:15:6d:01:02:03"
  serial_has wifi-a8000 "answer from 10.9.0.1 in "
  cp -r build/root build/wifi-root && rm build/wifi-root/arcane/system/firmware/WIFI_RAM_CODE_MT7961_1.bin.z
  jfs/target/release/mkjfs build/wifi-mt.img build/wifi-root >/dev/null
  wifi_start 7961
  BOOT_DISK=build/wifi-mt.img BOOT_EXTRA="-nic none $wifi_card" boot build/arcane.img wifi-mt-none until:make-wifi-mediatek.sh pause4
  air_end wifi-mt-none
  serial_has wifi-mt-none "wifi: 0e8d:7961 needs /arcane/system/firmware/WIFI_RAM_CODE_MT7961_1.bin.z, which is not on the disk (tools/make-wifi-mediatek.sh gets it)"
  rm -rf build/wifi-root build/wifi-mt.img
else
  echo "SKIP [wifi-mediatek] no program for the adapter (tools/make-wifi-mediatek.sh), or no Python with cryptography"
fi

# nonet: no card at all.
BOOT_EXTRA="-nic none" boot build/arcane.img nonet $(keys "net" "run ping 10.0.2.2")
serial_has nonet "network: none"
serial_has nonet "network: no card"
serial_has nonet "ping: no network"

# real-pc: what PCs have and QEMU leaves out: no 8254, no 8259, no HPET, no
# serial port, two USB 3 controllers, a screen of 3840x2160 with 512 MiB of
# memory (x2APIC left on by the firmware is not here: QEMU has it with KVM only).
apic() { serial_has "$1" "timer: $2"; serial_has "$1" "jsh> count welcome.txt"; serial_has "$1" "welcome.txt"; }
typed=$(keys "count welcome.txt")
BOOT_MENU="down ret" BOOT_EFI=cd BOOT_EXTRA="-machine q35,pit=off" boot build/arcane.img real-pit $typed
apic real-pit "local APIC timer"
serial_has real-pit "MHz, by HPET"
BOOT_MENU="down ret" BOOT_EFI=cd BOOT_EXTRA="-machine q35,pit=off,pic=off,hpet=off" boot build/arcane.img real-apic $typed
apic real-apic "local APIC timer"
serial_has real-apic "MHz, by ACPI timer"
BOOT_MENU="down ret" BOOT_EFI=cd BOOT_VGA=std BOOT_EXTRA="-machine q35,i8042=off -device pcie-root-port,id=rp,chassis=3,slot=3 -device qemu-xhci,id=x1 -device qemu-xhci,id=x2,bus=rp -device usb-kbd,bus=x2.0 -device usb-tablet,bus=x1.0" \
  boot build/arcane.img real-usb $typed
serial_has real-usb "keyboard controller: none"
serial_has real-usb "1 keyboards, 1 mice"
serial_has real-usb "jsh> count welcome.txt"
BOOT_MENU="down ret" BOOT_EFI=cd BOOT_MODE=3840x2160 BOOT_VGA=none BOOT_EXTRA="-machine q35 -device VGA,vgamem_mb=64" boot build/arcane.img real-4k $typed shot:real-4k
serial_has real-4k "screen: text 80x25 on 3840x2160"
serial_has real-4k "jsh> count welcome.txt"
# No COM1: the desktop is what tells. The boot menu waits for no key.
cp /usr/share/OVMF/OVMF_VARS_4M.fd build/ovmf-vars.fd
{ sleep 60; echo "screendump build/real-noserial.ppm"; sleep 1; echo quit; } | timeout 90 qemu-system-x86_64 -cpu max -m 512 \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd -drive if=pflash,format=raw,file=build/ovmf-vars.fd \
  -cdrom build/arcane.iso -vga std -display none -serial none -monitor stdio -no-reboot >/dev/null 2>&1
pixel real-noserial 5 5 000000 not
if python3 -c 'import sys; d=open("build/real-noserial.ppm","rb").read()[15:]; sys.exit(len({d[i:i+3] for i in range(0,len(d)-2,3)}) < 30)'
then echo "PASS [real-noserial] the desktop is there"; else echo "FAIL [real-noserial] no desktop"; ok=0; fi

# report: what this PC is made of in a text file on a FAT stick, by jsh and by
# kumi's entry (there on the stick arcane started from), with no network
# address nor file name in it.
rm -f build/report-stick.img; truncate -s 40M build/report-stick.img; PATH="$PATH:/usr/sbin" mkfs.fat -F 32 build/report-stick.img >/dev/null
echo hidden > build/my-secret.txt; mcopy -i build/report-stick.img build/my-secret.txt ::; rm build/my-secret.txt
report_has() { if grep -aqF -- "$2" "build/$1.txt"; then echo "PASS [$1] $2"; else echo "FAIL [$1] not in the report: $2"; ok=0; fi; }
report_clean() {
  if grep -aiqE '([0-9a-f]{2}:){5}[0-9a-f]{2}|([0-9]{1,3}\.){3}[0-9]{1,3}|secret|SERIAL77' "build/$1.txt"; then
    echo "FAIL [$1] something personal is in the report"; grep -aiE '([0-9a-f]{2}:){5}[0-9a-f]{2}|([0-9]{1,3}\.){3}[0-9]{1,3}|secret|SERIAL77' "build/$1.txt" | head -5; ok=0
  else echo "PASS [$1] nothing personal in it"; fi
}
BOOT_VGA=std BOOT_EXTRA="-acpitable file=jinxed/src/acpi/fixtures/i2c.aml -smbios type=1,manufacturer=Maker,product=Laptop,serial=SERIAL77 -device qemu-xhci -drive if=none,id=s,format=raw,file=build/report-stick.img -device usb-storage,drive=s,serial=SERIAL77 -device usb-ccid -device ich9-intel-hda" \
  boot build/arcane.img report-jsh $(keys "ls /arcane/usb/usb0/my-secret.txt" "write my-secret.txt words" "report") pause3
serial_has report-jsh "written: /arcane/usb/usb0/ARCANE-REPORT.TXT"
mtype -i build/report-stick.img ::ARCANE-REPORT.TXT > build/report-jsh.txt
report_has report-jsh "model: Laptop"
report_has report-jsh "FACP revision"
report_has report-jsh "timer: PIT"
report_has report-jsh "ata0: ATA, QEMU HARDDISK"
report_has report-jsh "== Not driven =="
report_has report-jsh "08e6:4433"
# Devices on I2C that the ACPI code tells of, on controllers QEMU has not.
report_has report-jsh "address 0x2c, 400 kHz, a pin for its interrupt, controller 00:15.1: no controller answers"
report_has report-jsh "address 0x3a, 100 kHz, interrupt 35 (level low), controller at 0xfedc4000 (Amd150): no controller answers"
report_has report-jsh "not used: the firmware shares the bus"
report_has report-jsh "4 keyboards, touchpads or touch screens on I2C: why is said above"
report_has report-jsh "jyu: ready - type help"
report_clean report-jsh
BOOT_VGA=std boot build/arcane.img report-none $(keys "report")
serial_has report-none "report: no USB stick with a FAT file system"
cp build/arcane.iso build/arcane-kept.iso
BOOT_MENU="down down down down ret" BOOT_EFI=usb BOOT_VGA=std BOOT_WAIT=5 boot build/arcane.img report-kumi pause3 shot:report-kumi
serial_has report-kumi "kumi: hardware report"
serial_has report-kumi "report: written to a USB stick"
python3 -c 'import struct; d=open("build/arcane.iso","rb").read(); open("build/report-esp.img","wb").write(d[struct.unpack_from("<I",d,454)[0]*512:])'
mv build/arcane-kept.iso build/arcane.iso
mtype -i build/report-esp.img ::ARCANE-REPORT.TXT > build/report-kumi.txt
report_has report-kumi "started by: UEFI"
report_has report-kumi "blue first"
report_clean report-kumi
rm -f build/report-stick.img build/report-esp.img

# crash-log: a machine check stops jinxed, which says it on the screen with
# the last messages; the machine is reset, and what jinxed said before is in
# a report on the disk, once.
cp build/arcane-disk.img build/crash-disk.img
BOOT_TIMEOUT=150 BOOT_DISK=build/crash-disk.img BOOT_VGA=std BOOT_REBOOT="" boot build/arcane.img crash-log \
  "mon:mce:0:1:0xb200000000000005:0x5:0:0" pause2 shot:crash-panic mon:system_reset pause15 $(keys "cat /arcane/system/logs/report.txt")
serial_has crash-log "machine check"
pixel crash-panic 5 5 aa2020
serial_has crash-log "log: the last start ended by a panic"
serial_has crash-log "notification: arcane: arcane did not end well last time"
serial_has crash-log "== Messages of the start before (it ended by a panic) =="
BOOT_DISK=build/crash-disk.img boot build/arcane.img crash-after
if grep -aq "the last start ended" build/crash-after.serial; then echo "FAIL [crash-after] a start with no messages in memory tells of a panic"; ok=0
else echo "PASS [crash-after] nothing to tell"; fi
rm -f build/crash-disk.img

# Leave the normal jinxed build in place for tools/run-qemu.sh.
tools/build.sh >/dev/null
[ "$ok" = 1 ]
