#!/usr/bin/env bash
# Boots jiro in QEMU, on the desktop. JIRO_CURSES=1 shows jyu in this
# terminal instead (80x25 text, no desktop).
# Your files live in build/my-disk.img (DISK=... to use another one). It is
# made once from build/jiro-disk.img; delete it to start again from scratch.
# Sound goes to this machine's speakers through an AC'97 card; JIRO_AUDIO
# picks QEMU's audio driver (pipewire, pa, coreaudio, dsound, sdl, alsa...;
# "off" for no sound card).
set -euo pipefail
cd "$(dirname "$0")/.."
DISK=${DISK:-build/my-disk.img}
if [ ! -e "$DISK" ]; then cp build/jiro-disk.img "$DISK"; fi
display=()
if [ "${JIRO_CURSES:-0}" = 1 ]; then display=(-display curses -vga cirrus); fi
audio=${JIRO_AUDIO:-}
if [ -z "$audio" ]; then
  # The first driver this QEMU has, in order of preference.
  have=$(qemu-system-x86_64 -audiodev help 2>/dev/null || true)
  for d in pipewire pa coreaudio dsound sdl alsa; do
    if grep -qx "$d" <<<"$have"; then audio=$d; break; fi
  done
fi
sound=()
if [ -n "$audio" ] && [ "$audio" != off ]; then
  sound=(-audiodev "$audio,id=snd" -device AC97,audiodev=snd)
fi
exec qemu-system-x86_64 -cpu max -drive format=raw,file=build/jiro.img,index=0 \
  -drive format=raw,file="$DISK",index=1 -serial stdio "${display[@]}" "${sound[@]}"
