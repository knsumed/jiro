#!/usr/bin/env bash
# Fetches the firmware of Bluetooth adapters (tools/bluetooth.lock) in
# build/bluetooth, under every name an adapter asks for, and the licences.
# build.sh puts all on the files disk, in /arcane/system/firmware/bluetooth,
# where jinxed looks for it.
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/bluetooth
have=build/bluetooth-have
mkdir -p $have
url=
rm -rf $out.new && mkdir -p $out.new
while read -r path sum names; do
  case "$path" in \#*|"") continue ;; from) url=$sum; continue ;; esac
  name=${path##*/}
  if ! echo "$sum  $have/$name" | sha256sum -c --status 2>/dev/null; then
    curl -fsSL --retry 3 -o "$have/$name.part" "${url/PATH/$path}"
    if ! echo "$sum  $have/$name.part" | sha256sum -c --status; then
      rm -f "$have/$name.part"
      echo "error: $path is not the file of tools/bluetooth.lock" >&2
      exit 1
    fi
    mv "$have/$name.part" "$have/$name"
  fi
  # mkjfs stores what is the same once.
  for n in $name $names; do ln "$have/$name" "$out.new/$n"; done
done < tools/bluetooth.lock
rm -rf $out && mv $out.new $out
