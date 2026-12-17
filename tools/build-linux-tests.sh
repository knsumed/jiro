#!/usr/bin/env bash
# Builds the Linux test programs of tests/linux into OUT (default
# build/linux-tests): C with musl-gcc -static-pie, and a Rust one with std.
# Also "fixed" and "dynamic": builds jiro must refuse, for now.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-build/linux-tests}
mkdir -p "$out"
for src in tests/linux/*.c; do
  musl-gcc -static-pie -O2 -Wall -o "$out/$(basename "$src" .c)" "$src"
done
musl-gcc -static -no-pie -O2 -o "$out/fixed" tests/linux/hello.c
musl-gcc -O2 -o "$out/dynamic" tests/linux/hello.c
if rustup target list --installed 2>/dev/null | grep -q x86_64-unknown-linux-musl; then
  (cd tests/linux/rust && RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie" \
    cargo build --release --quiet --target x86_64-unknown-linux-musl)
  cp tests/linux/rust/target/x86_64-unknown-linux-musl/release/rusty "$out/rusty"
fi
echo "built the Linux test programs in $out"
