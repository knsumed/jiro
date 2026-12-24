#!/usr/bin/env bash
# Builds jifox: Firefox from Alpine Linux (the packages pinned in
# tools/jifox.lock), with arcane's privacy settings (tools/jifox/policies.json)
# and uBlock Origin, in build/jifox/root; then an arcane disk holding it in the
# Linux tree: build/jifox-disk.img (build/root plus /arcane/linux).
#   tools/make-jifox.sh            from the lock
#   tools/make-jifox.sh --latest   update the lock to Alpine's latest stable
#                                  branch first
# Run tools/build.sh before (it makes build/root).
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/jifox/root
python3 tools/linux-root.py tools/jifox.lock "$out" --flat ${1:+"$1"}
cp tools/jifox/policies.json "$out/usr/lib/firefox/distribution/policies.json"
musl-gcc -static-pie -O2 -Wall -o "$out/usr/bin/jifox" tools/jifox/jifox.c
# What Alpine's install triggers make: the caches GTK, GLib and fontconfig
# read (image loaders, MIME types, settings schemas, fonts). Run in the
# tree itself, as apk would (chroot: run as root).
for t in "gdk-pixbuf-query-loaders --update-cache" "update-mime-database /usr/share/mime" \
         "glib-compile-schemas /usr/share/glib-2.0/schemas" "gio-querymodules /usr/lib/gio/modules" "fc-cache -s"; do
  # shellcheck disable=SC2086
  env -i HOME=/tmp PATH=/usr/bin:/bin /usr/sbin/chroot "$out" /usr/bin/$t
done
# What Firefox reads at start that the packages leave to the system.
mkdir -p "$out/etc" "$out/tmp" "$out/var/lib/dbus" "$out/root"
echo "arcane" > "$out/etc/hostname"
# A fixed id: the same on every arcane, so it tells nothing about this one.
echo "6a69726f6a69726f6a69726f6a69726f" > "$out/var/lib/dbus/machine-id"
cp "$out/var/lib/dbus/machine-id" "$out/etc/machine-id"

[ -d build/root ] || { echo "make-jifox: run tools/build.sh first" >&2; exit 1; }
rm -rf build/jifox-disk-root
cp -r build/root build/jifox-disk-root
cp -r "$out"/. build/jifox-disk-root/arcane/linux/
rm -f build/jifox-disk.img
jfs/target/release/mkjfs build/jifox-disk.img build/jifox-disk-root
echo "make-jifox: build/jifox-disk.img ($(du -sh build/jifox-disk-root/arcane/linux | cut -f1) of Linux tree)"
