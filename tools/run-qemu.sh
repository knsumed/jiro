#!/usr/bin/env bash
# Boots jiro in QEMU. JIRO_CURSES=1 shows the screen in this terminal.
set -euo pipefail
cd "$(dirname "$0")/.."
display=()
if [ "${JIRO_CURSES:-0}" = 1 ]; then display=(-display curses); fi
exec qemu-system-x86_64 -drive format=raw,file=build/jiro.img -serial stdio "${display[@]}"
