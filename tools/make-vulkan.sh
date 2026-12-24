#!/usr/bin/env bash
# Builds Vulkan for arcane: the Vulkan loader, Mesa's lavapipe (Vulkan on the
# CPU: LLVM compiles the shaders) and vulkan-tools (vulkaninfo, vkcube), from
# the Alpine packages pinned in tools/vulkan.lock, in build/vulkan/root.
# build.sh does not take it (the tree is about 250 MiB); test-boot.sh puts it
# in the Linux tree of the disk it uses for Vulkan.
#   tools/make-vulkan.sh            from the lock
#   tools/make-vulkan.sh --latest   update the lock to Alpine's latest stable
#                                   branch first
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/vulkan/root
python3 tools/linux-root.py tools/vulkan.lock "$out" --flat ${1:+"$1"}
# jfs has no links, so the flat tree holds LLVM three times; lavapipe loads
# it by its soname, from /usr/lib.
llvm=$(find "$out/usr/lib/llvm"*/lib -name 'libLLVM*.so*' | head -1)
soname=$(readelf -d "$out/usr/lib/libvulkan_lvp.so" | sed -n 's/.*NEEDED.*\[\(libLLVM[^]]*\)\]/\1/p')
mv "$llvm" "$out/usr/lib/$soname"
rm -rf "$out/usr/lib/llvm"* "$out/usr/lib/libLLVM-"*.so
# The SPIR-V tools come with spirv-tools; lavapipe needs only its library.
rm -f "$out/usr/bin/spirv-"*
echo "make-vulkan: $out ($(du -sh "$out" | cut -f1))"
