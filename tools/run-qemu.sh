#!/usr/bin/env bash
# Boots jiro in QEMU. JIRO_CURSES=1 shows the screen in this terminal.
# Your files live in build/my-disk.img (DISK=... to use another one). It is
# made once from build/jiro-disk.img; delete it to start again from scratch.
set -euo pipefail
cd "$(dirname "$0")/.."
DISK=${DISK:-build/my-disk.img}
if [ ! -e "$DISK" ]; then cp build/jiro-disk.img "$DISK"; fi
display=()
if [ "${JIRO_CURSES:-0}" = 1 ]; then display=(-display curses); fi
exec qemu-system-x86_64 -drive format=raw,file=build/jiro.img,index=0 \
  -drive format=raw,file="$DISK",index=1 -serial stdio "${display[@]}"
