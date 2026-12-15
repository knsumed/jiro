#!/usr/bin/env bash
# Boot tests in QEMU (headless). Builds two images and checks the serial log
# (COM1) and the VGA text screen of each:
#  1. build/jiro.img        boots, maps memory, loads the IDT
#  2. build/jiro-panic.img  reads address 0 and must show the panic screen
set -u
cd "$(dirname "$0")/.."
ok=1

# boot IMG NAME: boots IMG, writes build/NAME.serial and build/NAME.vga
boot() {
  rm -f "build/$2.serial" "build/$2.vga"
  { sleep 3; echo "pmemsave 0xb8000 4000 build/$2.vga"; sleep 1; echo "quit"; } |
    timeout 20 qemu-system-x86_64 -drive format=raw,file="$1" \
      -display none -serial "file:build/$2.serial" -monitor stdio -no-reboot >/dev/null 2>&1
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

tools/build.sh >/dev/null || { echo "FAIL: build"; exit 1; }
boot build/jiro.img normal
screen_starts normal "jiro"
serial_has normal "jiro 0.1"
serial_has normal "idt: on"
serial_has normal "paging: on"
serial_has normal "free frames"
if grep -q "kiro panic" build/normal.serial 2>/dev/null; then echo "FAIL [normal] unexpected panic"; ok=0; fi

IMG=build/jiro-panic.img KIRO_FEATURES=panic-test tools/build.sh >/dev/null || { echo "FAIL: panic build"; exit 1; }
boot build/jiro-panic.img panic
screen_starts panic "kiro panic"
serial_has panic "kiro panic"
serial_has panic "exception: page fault"
serial_has panic "cr2:       0x0"

# Leave the normal kiro build in place for tools/run-qemu.sh.
tools/build.sh >/dev/null
[ "$ok" = 1 ]
