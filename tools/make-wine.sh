#!/usr/bin/env bash
# Builds Wine for jiro, from the Alpine packages pinned in tools/wine.lock,
# in build/wine/root: Wine itself, its Wayland driver's libraries, fonts.
# Its Windows side ("prefix": C:, the registry) is made here once, in the
# tree (chroot, as apk would), so that jiro does not spend minutes on it:
# /jiro/linux/root/.wine. Only 64-bit Windows programs for now (the 32-bit
# half of Wine is left out: it doubles the size).
#   tools/make-wine.sh            from the lock
#   tools/make-wine.sh --latest   update the lock first
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/wine/root
python3 tools/linux-root.py tools/wine.lock "$out" --flat ${1:+"$1"}
rm -rf "$out/usr/lib/wine/i386-windows"
mkdir -p "$out/root" "$out/tmp"
env -i HOME=/root PATH=/usr/bin:/bin WINEDEBUG=-all WINEPREFIX=/root/.wine WINEDLLOVERRIDES="mscoree,mshtml=" \
  /usr/sbin/chroot "$out" /usr/bin/wine wineboot --init >/dev/null 2>&1
env -i HOME=/root PATH=/usr/bin:/bin WINEPREFIX=/root/.wine /usr/sbin/chroot "$out" /usr/bin/wineserver --wait
# jiro shows other file times than the host: Wine would think its files
# newer than the prefix and update it at every start (minutes, and the disk
# fills). "disable" turns that check off.
echo disable > "$out/root/.wine/.update-timestamp"
echo "make-wine: $out ($(du -sh "$out" | cut -f1), prefix $(du -sh "$out/root/.wine" | cut -f1))"
