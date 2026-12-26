#!/usr/bin/env bash
# Fetches what MediaTek's Wi-Fi chips need (tools/wifi-mediatek.lock) in
# build/wifi-mediatek, and packs it in build/wifi-mediatek-packed: 2 MB in
# place of 3, on a files disk that is in memory when arcane starts from a
# stick or a CD. A program is NAME.z there: its length (4 bytes), then a zlib
# stream of MediaTek's file as it is. build.sh puts them on the files disk, in
# /arcane/system/firmware, where jinxed looks for them.
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/wifi-mediatek
mkdir -p $out
tag=
while read -r sum name; do
  if [ -z "$name" ]; then tag=$sum; continue; fi
  if echo "$sum  $out/$name" | sha256sum -c --status 2>/dev/null; then continue; fi
  dir=mediatek/
  case $name in LICENCE*) dir= ;; esac
  url="https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/$dir$name?h=$tag"
  curl -fsSL --retry 3 -o "$out/part" "$url"
  if ! echo "$sum  $out/part" | sha256sum -c --status; then
    rm -f $out/part
    echo "error: $url is not the file of tools/wifi-mediatek.lock" >&2
    exit 1
  fi
  mv $out/part "$out/$name"
done < <(grep -v '^#' tools/wifi-mediatek.lock)
python3 -I - $out $out-packed <<'E'
import os, sys, zlib
src, to = sys.argv[1:]
os.makedirs(to, exist_ok=True)
for name in os.listdir(src):
    if name == "part":
        continue
    at, packed = os.path.join(src, name), name.endswith(".bin")
    new = os.path.join(to, name + ".z" * packed)
    if os.path.exists(new) and os.path.getmtime(new) >= os.path.getmtime(at):
        continue
    with open(at, "rb") as f:
        b = f.read()
    with open(new + ".part", "wb") as f:
        f.write(len(b).to_bytes(4, "little") + zlib.compress(b, 9) if packed else b)
    os.rename(new + ".part", new)
E
