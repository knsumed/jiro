#!/usr/bin/env bash
# tools/shot.sh OUT.png "line" "line"...: boots arcane (with a fresh copy of the
# data disk), types each line followed by Enter, and saves the screen.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$1; shift
cp build/arcane-disk.img build/shot-disk.img
keys=$(python3 -c '
import sys
names = {" ": "spc", ".": "dot", "/": "slash", "-": "minus"}
print(" ".join(" ".join(names.get(c, c) for c in l) + " ret" for l in sys.argv[1:]))' clear "$@")
# kumi, the boot menu: Enter as soon as arcane-boot shows it, then jinxed.
rm -f build/shot.serial
{ for _ in $(seq 300); do grep -q "kumi: menu" build/shot.serial 2>/dev/null && break; sleep 0.1; done
  echo "sendkey ret"; sleep 3; for k in $keys; do echo "sendkey $k"; sleep 0.12; done
  sleep "${SHOT_WAIT:-2}"; echo "screendump build/shot.ppm"; sleep 1; echo quit; } |
  timeout 300 qemu-system-x86_64 -cpu max -drive format=raw,file=build/arcane.img,index=0 \
    -drive format=raw,file=build/shot-disk.img,index=1 -display none -monitor stdio -no-reboot -serial file:build/shot.serial \
    -audiodev none,id=snd -device AC97,audiodev=snd >/dev/null 2>&1
python3 -c "from PIL import Image; import sys; Image.open('build/shot.ppm').save(sys.argv[1])" "$out"
