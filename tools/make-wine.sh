#!/usr/bin/env bash
# Builds Wine for arcane, from the Alpine packages pinned in tools/wine.lock,
# in build/wine/root: Wine itself, its Wayland driver's libraries, fonts,
# Vulkan (the loader and Mesa's lavapipe) and DXVK (tools/dxvk.lock), so
# that Direct3D programs draw through Vulkan, as with Proton.
# Its Windows side ("prefix": C:, the registry) is made here once, in the
# tree (chroot, as apk would), so that arcane does not spend minutes on it:
# /arcane/linux/root/.wine. Only 64-bit Windows programs for now (the 32-bit
# half of Wine is left out: it doubles the size).
#   tools/make-wine.sh            from the lock
#   tools/make-wine.sh --latest   update the lock first
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/wine/root
python3 tools/linux-root.py tools/wine.lock "$out" --flat ${1:+"$1"}
rm -rf "$out/usr/lib/wine/i386-windows"
# jfs has no links, so the flat tree holds LLVM three times; lavapipe loads
# it by its soname, from /usr/lib (as tools/make-vulkan.sh).
llvm=$(find "$out/usr/lib/llvm"*/lib -name 'libLLVM*.so*' | head -1)
soname=$(readelf -d "$out/usr/lib/libvulkan_lvp.so" | sed -n 's/.*NEEDED.*\[\(libLLVM[^]]*\)\]/\1/p')
mv "$llvm" "$out/usr/lib/$soname"
rm -rf "$out/usr/lib/llvm"* "$out/usr/lib/libLLVM-"*.so
rm -f "$out/usr/bin/spirv-"*
mkdir -p "$out/root" "$out/tmp"
env -i HOME=/root PATH=/usr/bin:/bin WINEDEBUG=-all WINEPREFIX=/root/.wine WINEDLLOVERRIDES="mscoree,mshtml=" \
  /usr/sbin/chroot "$out" /usr/bin/wine wineboot --init >/dev/null 2>&1
# DXVK: its DLLs in system32 and Wine told to take them, not its own.
read -r _ dv url sha < <(grep -v '^#' tools/dxvk.lock)
apk=build/cache/dxvk-$dv.apk
mkdir -p build/cache
[ -f "$apk" ] || curl -sfL -o "$apk" "$url"
echo "$sha  $apk" | sha256sum -c --quiet
sys="$out/root/.wine/drive_c/windows/system32"
tar xzf "$apk" -C "$sys" --strip-components=4 usr/share/dxvk/x64 2>/dev/null
mkdir -p "$out/usr/share/licenses/dxvk"
cat > "$out/usr/share/licenses/dxvk/LICENSE" <<'EOT'
DXVK (https://github.com/doitsujin/dxvk), from Alpine's dxvk package.

Copyright (c) 2017 Philip Rebohle
Copyright (c) 2019 Joshua Ashton

zlib/libpng license

This software is provided 'as-is', without any express or implied
warranty. In no event will the authors be held liable for any damages
arising from the use of this software.

Permission is granted to anyone to use this software for any purpose,
including commercial applications, and to alter it and redistribute it
freely, subject to the following restrictions:

- The origin of this software must not be misrepresented; you must not
  claim that you wrote the original software. If you use this software
  in a product, an acknowledgment in the product documentation would be
  appreciated but is not required.

- Altered source versions must be plainly marked as such, and must not
  be misrepresented as being the original software.

- This notice may not be removed or altered from any source
  distribution.
EOT
for dll in d3d8 d3d9 d3d10core d3d11 dxgi; do
  env -i HOME=/root PATH=/usr/bin:/bin WINEDEBUG=-all WINEPREFIX=/root/.wine /usr/sbin/chroot "$out" \
    /usr/bin/wine reg add 'HKCU\Software\Wine\DllOverrides' /v "$dll" /d native /f >/dev/null 2>&1
done
env -i HOME=/root PATH=/usr/bin:/bin WINEPREFIX=/root/.wine /usr/sbin/chroot "$out" /usr/bin/wineserver --wait
# arcane shows other file times than the host: Wine would think its files
# newer than the prefix and update it at every start (minutes, and the disk
# fills). "disable" turns that check off.
echo disable > "$out/root/.wine/.update-timestamp"
echo "make-wine: $out ($(du -sh "$out" | cut -f1), prefix $(du -sh "$out/root/.wine" | cut -f1))"
