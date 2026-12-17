#!/usr/bin/env bash
# tools/shot.sh OUT.png "line" "line"...: boots jiro (with a fresh copy of the
# data disk), types each line followed by Enter, and saves the screen.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$1; shift
cp build/jiro-disk.img build/shot-disk.img
keys=$(python3 -c '
import sys
names = {" ": "spc", ".": "dot", "/": "slash", "-": "minus"}
print(" ".join(" ".join(names.get(c, c) for c in l) + " ret" for l in sys.argv[1:]))' clear "$@")
{ sleep 3; for k in $keys; do echo "sendkey $k"; sleep 0.12; done
  sleep "${SHOT_WAIT:-2}"; echo "screendump build/shot.ppm"; sleep 1; echo quit; } |
  timeout 300 qemu-system-x86_64 -cpu max -drive format=raw,file=build/jiro.img,index=0 \
    -drive format=raw,file=build/shot-disk.img,index=1 -display none -monitor stdio -no-reboot \
    -audiodev none,id=snd -device AC97,audiodev=snd >/dev/null 2>&1
python3 -c "from PIL import Image; import sys; Image.open('build/shot.ppm').save(sys.argv[1])" "$out"
