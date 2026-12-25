#!/usr/bin/env bash
# Builds OpenGL for arcane: Mesa's EGL and OpenGL ES (virgl draws with the
# host's GPU, through virtio-gpu; without one llvmpipe draws on the CPU), from
# the Alpine packages pinned in tools/gl.lock, in build/gl/root, and weston's
# simple EGL client, from the package tools/update-wayland.sh fetched.
# build.sh does not take it (the tree is about 250 MiB); test-boot.sh puts it
# in the Linux tree of the disk it uses for OpenGL.
#   tools/make-gl.sh            from the lock
#   tools/make-gl.sh --latest   update the lock to Alpine's latest stable
#                               branch first
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/gl/root
[ -d build/wayland/root/weston-clients ] || tools/update-wayland.sh
python3 tools/linux-root.py tools/gl.lock "$out" --flat ${1:+"$1"}
# jfs has no links, so the flat tree holds LLVM more than once; Mesa loads it
# by its soname, from /usr/lib.
llvm=$(find "$out/usr/lib" -name 'libLLVM*.so*' | head -1)
soname=$(readelf -d "$out"/usr/lib/libgallium-*.so | sed -n 's/.*NEEDED.*\[\(libLLVM[^]]*\)\]/\1/p')
mv "$llvm" "$out/$soname"
rm -rf "$out/usr/lib/llvm"* "$out/usr/lib/"libLLVM*
mv "$out/$soname" "$out/usr/lib/$soname"
rm -f "$out/usr/bin/spirv-"*
mkdir -p "$out/usr/bin"
cp build/wayland/root/weston-clients/usr/bin/weston-simple-egl "$out/usr/bin/"
# Our own test, against that Mesa.
ln -sf /usr/lib/x86_64-linux-musl/libc.so build/gl/libc.musl-x86_64.so.1
musl-gcc -O2 -Wall -o "$out/usr/bin/gltest" tests/linux/gl/gltest.c -L"$out/usr/lib" -Wl,--unresolved-symbols=ignore-in-shared-libs -l:libEGL.so.1 -l:libGLESv2.so.2
echo "make-gl: $out ($(du -sh "$out" | cut -f1))"
