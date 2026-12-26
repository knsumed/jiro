#!/usr/bin/env bash
# Fetches the programs of the Wi-Fi adapters (tools/wifi.lock) in build/wifi,
# each maker's licences beside them (*.txt). build.sh puts all of them on the
# files disk, in /arcane/system/firmware, where jinxed looks for them.
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/wifi
mkdir -p $out
while read -r url sum licence files; do
  deb=$out/$sum.deb
  if ! echo "$sum  $deb" | sha256sum -c --status 2>/dev/null; then
    curl -fsSL --retry 3 -o "$deb.part" "$url"
    if ! echo "$sum  $deb.part" | sha256sum -c --status; then
      rm -f "$deb.part"
      echo "error: $url is not the package of tools/wifi.lock" >&2
      exit 1
    fi
    mv "$deb.part" "$deb"
  fi
  # licence is where it is in the package, and its name here; so is each file.
  for f in $licence $files; do
    dpkg-deb --fsys-tarfile "$deb" | tar -xO "./usr/${f%%=*}" > "$out/${f##*=}"
  done
done < <(grep -v '^#' tools/wifi.lock)
# Debian's file has the licences of all makers: only Realtek's is for these.
sed -n '/^License: binary-redist-Realtek-restrictive/,/^$/p' $out/realtek.txt > $out/realtek.part
test -s $out/realtek.part
{ echo "The files rtl*.bin and rtw*.bin beside this one: programs that run in Realtek's Wi-Fi chips."
  echo "Copyright: 2009-2010, Realtek Semiconductor Corporation"; cat $out/realtek.part
  # The licence of rtw88 asks for its text with the compiled driver too.
  echo; echo "jinxed's driver for the chips of the rtw*.bin follows Linux' rtw88:"; echo
  echo "Copyright(c) 2024 Realtek Corporation (rtw88xxa.c, rtw8812a.c, rtw8821a.c)"
  sed -n '/^\/\/! Copyright(c) 2018/,/POSSIBILITY OF SUCH DAMAGE/s,^//! \{0\,1\},,p' jinxed/src/wifi/realtek/ac.rs; } > $out/realtek.txt
grep -q 'POSSIBILITY OF SUCH DAMAGE' $out/realtek.txt
rm $out/realtek.part
