#!/usr/bin/env bash
# Boots build/jiro.img headless and checks that jiro reached kiro:
#  - the serial port (COM1) printed "jiro 0.1"
#  - the first 4 characters of the VGA text screen are "jiro"
set -u
cd "$(dirname "$0")/.."
IMG=build/jiro.img
if [ ! -f "$IMG" ]; then echo "FAIL: $IMG missing (run tools/build.sh)"; exit 1; fi
rm -f build/serial.log build/vga.bin

{ sleep 3; echo "pmemsave 0xb8000 4000 build/vga.bin"; sleep 1; echo "quit"; } |
  timeout 20 qemu-system-x86_64 -drive format=raw,file="$IMG" \
    -display none -serial file:build/serial.log -monitor stdio -no-reboot >/dev/null 2>&1

ok=1
if grep -q "jiro 0.1" build/serial.log 2>/dev/null; then
  echo "PASS: serial shows 'jiro 0.1'"
else
  echo "FAIL: serial does not show 'jiro 0.1'"; ok=0
fi
screen=$(python3 -c 'import sys; d=open(sys.argv[1],"rb").read(); print(bytes(d[i] for i in range(0,8,2)).decode("ascii","replace"))' build/vga.bin 2>/dev/null)
if [ "$screen" = "jiro" ]; then
  echo "PASS: screen starts with 'jiro'"
else
  echo "FAIL: screen starts with '$screen'"; ok=0
fi
[ "$ok" = 1 ]
