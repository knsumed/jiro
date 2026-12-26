#!/usr/bin/env bash
# Fetches what Intel's Wi-Fi cards need (tools/wifi-intel.lock) in
# build/wifi-intel. build.sh puts it on the files disk, in
# /arcane/system/firmware, where jinxed looks for it.
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/wifi-intel
mkdir -p $out
tag=
while read -r sum name; do
  if [ -z "$name" ]; then tag=$sum; continue; fi
  if echo "$sum  $out/$name" | sha256sum -c --status 2>/dev/null; then continue; fi
  url="https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/$name?h=$tag"
  curl -fsSL --retry 3 -o "$out/part" "$url"
  if ! echo "$sum  $out/part" | sha256sum -c --status; then
    rm -f $out/part
    echo "error: $url is not the file of tools/wifi-intel.lock" >&2
    exit 1
  fi
  mv $out/part "$out/$name"
done < <(grep -v '^#' tools/wifi-intel.lock)
