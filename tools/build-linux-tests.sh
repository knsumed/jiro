#!/usr/bin/env bash
# Builds the Linux test programs of tests/linux into OUT (default
# build/linux-tests): C with musl-gcc -static-pie, and a Rust one with std.
# "fixed" is linked at 0x400000, "low" where jinxed is; "dynamic", "dl" and libgreet.so are
# linked against musl's libc.so (arcane has it in /arcane/linux/lib).
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-build/linux-tests}
mkdir -p "$out"
# (The kernel's headers, seccomp's for one, are the host's.)
for src in tests/linux/*.c tests/linux/ltp/ltprun.c; do
  musl-gcc -static-pie -O2 -Wall -idirafter /usr/include -idirafter /usr/include/x86_64-linux-gnu -o "$out/$(basename "$src" .c)" "$src"
done
musl-gcc -static -no-pie -O2 -o "$out/fixed" tests/linux/hello.c
musl-gcc -static -no-pie -O2 -Wl,-Ttext-segment=0x100000 -o "$out/low" tests/linux/hello.c
musl-gcc -O2 -o "$out/dynamic" tests/linux/hello.c
musl-gcc -O2 -fPIC -shared -o "$out/libgreet.so" tests/linux/dynamic/greet.c
musl-gcc -O2 -Wall -o "$out/dl" tests/linux/dynamic/dl.c
# A Wayland client, against the real libwayland-client (Alpine's, as on the
# disk; tools/update-wayland.sh fetches it).
w=build/wayland/root
if [ -f "$w/wayland-libs-client/usr/lib/libwayland-client.so.0" ] || tools/update-wayland.sh >/dev/null 2>&1; then
  mkdir -p build/wayland/link
  cp -L "$w/wayland-libs-client/usr/lib/libwayland-client.so.0" build/wayland/link/libwayland-client.so
  ln -sf /usr/lib/x86_64-linux-musl/libc.so build/wayland/link/libc.musl-x86_64.so.1
  musl-gcc -O2 -Wall -I"$w/wayland-dev/usr/include" -Itests/linux/wayland -o "$out/wltest" \
    tests/linux/wayland/wltest.c tests/linux/wayland/xdg-shell-protocol.c -Lbuild/wayland/link -Wl,-rpath-link,build/wayland/link -lwayland-client
fi
if rustup target list --installed 2>/dev/null | grep -q x86_64-unknown-linux-musl; then
  (cd tests/linux/rust && RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie" \
    cargo build --release --quiet --target x86_64-unknown-linux-musl)
  cp tests/linux/rust/target/x86_64-unknown-linux-musl/release/rusty "$out/rusty"
fi
# Programs built against glibc, as most Linux programs are, with the
# host's glibc (its loader and libc.so.6) in a tree for the disk's Linux
# root, GLIBC (default build/glibc-root). glibc is LGPL: it stays in build/.
glibc=${2:-build/glibc-root}
if [ -f /lib64/ld-linux-x86-64.so.2 ] && command -v gcc >/dev/null; then
  gcc -O2 -Wall -pthread -o "$out/gnu" tests/linux/glibc/gnu.c
  rm -rf "$glibc" && mkdir -p "$glibc/lib64" "$glibc/lib/x86_64-linux-gnu"
  cp -L /lib64/ld-linux-x86-64.so.2 "$glibc/lib64/"
  cp -L /lib/x86_64-linux-gnu/libc.so.6 "$glibc/lib/x86_64-linux-gnu/"
fi
# i386 programs (with gcc-multilib): one static PIE, one against the
# host's i386 glibc (its loader in /lib, libc.so.6 in /lib32).
if [ -f /lib32/libc.so.6 ] && gcc -m32 -static-pie -O2 -Wall -pthread -o "$out/x32" tests/linux/i386/x32.c 2>/dev/null; then
  gcc -m32 -O2 -Wall -pthread -o "$out/x32dyn" tests/linux/i386/x32.c
  gcc -m32 -static-pie -O2 -Wall -o "$out/snd32" tests/linux/snd.c
  mkdir -p "$glibc/lib" "$glibc/lib32"
  cp -L /lib/ld-linux.so.2 "$glibc/lib/"
  cp -L /lib32/libc.so.6 "$glibc/lib32/"
fi
echo "built the Linux test programs in $out"
