#!/usr/bin/env bash
# Fetches the AR9271's program (tools/wifi.lock) in build/wifi: htc_9271.fw
# and htc_9271.txt, its licences. build.sh puts both on the files disk, in
# /arcane/system/firmware, where jinxed looks for it.
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/wifi
read -r url sum < <(grep -v '^#' tools/wifi.lock)
mkdir -p $out
deb=$out/$sum.deb
if ! echo "$sum  $deb" | sha256sum -c --status 2>/dev/null; then
  curl -fsSL --retry 3 -o $deb.part "$url"
  if ! echo "$sum  $deb.part" | sha256sum -c --status; then
    rm -f $deb.part
    echo "error: $url is not the package of tools/wifi.lock" >&2
    exit 1
  fi
  mv $deb.part $deb
fi
dpkg-deb --fsys-tarfile $deb | tar -xO ./usr/lib/firmware/ath9k_htc/htc_9271-1.4.0.fw > $out/htc_9271.fw
dpkg-deb --fsys-tarfile $deb | tar -xO ./usr/share/doc/firmware-ath9k-htc/copyright > $out/htc_9271.txt
